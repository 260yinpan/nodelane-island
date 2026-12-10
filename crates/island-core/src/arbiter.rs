//! Event-driven arbitration of the Dock and its single attached expansion (ADR-0008).
use crate::activity::*;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Activity(ActivityId),
    Alert(AlertId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decision {
    /// None denotes Idle.
    pub primary: Option<Owner>,
    pub minimal: Option<ActivityId>,
    pub expanded: Option<Owner>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    AlertEnded(AlertId, AlertEndReason),
    UndeclaredChannel(ChannelId),
}

/// A user setting overrides only the fields it supplies.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChannelOverride {
    pub resident: Option<Residency>,
    pub level: Option<InterruptionLevel>,
    pub enabled: Option<bool>,
    pub break_fullscreen: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct PluginPolicy {
    pub enabled: bool,
    pub priority: Option<u8>,
    pub channels: BTreeMap<Arc<str>, ChannelPolicy>,
    pub overrides: BTreeMap<Arc<str>, ChannelOverride>,
}

impl Default for PluginPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            priority: None,
            channels: BTreeMap::new(),
            overrides: BTreeMap::new(),
        }
    }
}

struct Activity {
    snapshot: Box<ActivitySnapshot>,
    arrival: u64,
    resident: Residency,
    priority: u8,
    detached: bool,
    grace: Option<Duration>,
}

impl Activity {
    fn always_priority(&self) -> Option<u8> {
        (self.resident == Residency::Always && !self.detached).then_some(self.priority)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stay {
    Queued(Duration),
    Until(Duration),
    Paused(Duration),
}

impl Stay {
    fn remaining(self, now: Duration) -> Duration {
        match self {
            Self::Until(at) => at.saturating_sub(now),
            Self::Queued(left) | Self::Paused(left) => left,
        }
    }
}

struct Alert {
    snapshot: Box<AlertSnapshot>,
    channel: Arc<str>,
    level: InterruptionLevel,
    breaks_hidden: bool,
    expires: Duration,
    stay: Stay,
}

impl Alert {
    fn active(&self) -> bool {
        !matches!(self.stay, Stay::Queued(_))
    }

    fn deadline(&self) -> Option<Duration> {
        match self.stay {
            Stay::Until(at) => Some(at),
            Stay::Queued(_) if self.level == InterruptionLevel::Banner => Some(self.expires),
            _ => None,
        }
    }
}

pub(crate) struct PreviousRank {
    id: ActivityId,
    priority: Option<u8>,
    always: Option<u8>,
}

#[derive(Default)]
pub struct Arbiter {
    policies: BTreeMap<Arc<str>, PluginPolicy>,
    activities: BTreeMap<ActivityId, Activity>,
    // Within a level, storage order is FIFO. A paused banner keeps its position at the head.
    alerts: Vec<Alert>,
    arrival: u64,
    selected: Option<ActivityId>,
    return_at: Option<Duration>,
    dock_inside: bool,
    wheel_at: Option<Duration>,
    user_expanded: Option<ActivityId>,
    hidden: bool,
    notices: Vec<Notice>,
    decision: Decision,
}

#[derive(Clone, Copy)]
enum Kind {
    Activity,
    Alert,
}

struct Resolved<'a> {
    name: &'a str,
    policy: ChannelPolicy,
    unknown: bool,
    breaks_hidden: bool,
}

fn resolve<'a>(
    policies: &'a BTreeMap<Arc<str>, PluginPolicy>,
    id: &ActivityId,
    requested: &'a str,
    kind: Kind,
) -> Resolved<'a> {
    let plugin = policies.get(&id.plugin);
    let enabled = plugin.is_none_or(|p| p.enabled);
    let default = match kind {
        Kind::Activity => DEFAULT_ACTIVITY_CHANNEL,
        Kind::Alert => DEFAULT_ALERT_CHANNEL,
    };
    let host = matches!(kind, Kind::Alert)
        && id.plugin.as_ref() == HOST_ALERT_CHANNEL
        && requested == HOST_ALERT_CHANNEL;
    let declared = |name: &str| {
        plugin
            .and_then(|p| p.channels.get(name))
            .copied()
            .filter(|policy| {
                matches!(
                    (kind, policy),
                    (Kind::Activity, ChannelPolicy::Activity { .. })
                        | (Kind::Alert, ChannelPolicy::Alert { .. })
                )
            })
    };
    let unknown = !host
        && (requested == HOST_ALERT_CHANNEL
            || requested != default && declared(requested).is_none());
    let name = if unknown { default } else { requested };
    let base = if host { None } else { declared(name) }.unwrap_or(match kind {
        Kind::Activity => ChannelPolicy::DEFAULT_ACTIVITY,
        Kind::Alert => ChannelPolicy::DEFAULT_ALERT,
    });
    let settings = plugin
        .and_then(|p| p.overrides.get(name))
        .copied()
        .unwrap_or_default();
    let effective = match base {
        ChannelPolicy::Activity { resident } => ChannelPolicy::Activity {
            resident: if enabled {
                settings.resident.unwrap_or(resident)
            } else {
                Residency::Off
            },
        },
        ChannelPolicy::Alert {
            level,
            enabled: channel,
        } => ChannelPolicy::Alert {
            level: if host {
                InterruptionLevel::Banner
            } else {
                settings.level.unwrap_or(level)
            },
            enabled: enabled && settings.enabled.unwrap_or(channel),
        },
    };
    Resolved {
        name,
        policy: effective,
        unknown,
        breaks_hidden: settings.break_fullscreen == Some(true)
            && matches!(
                effective,
                ChannelPolicy::Alert {
                    level: InterruptionLevel::Prominent,
                    ..
                }
            ),
    }
}

fn duration(snapshot: &AlertSnapshot, level: InterruptionLevel) -> Duration {
    match level {
        InterruptionLevel::Peek => PEEK_DURATION,
        InterruptionLevel::Banner => snapshot.duration.unwrap_or(BANNER_DURATION),
        InterruptionLevel::Prominent => snapshot
            .duration
            .unwrap_or(PROMINENT_MAX_DURATION)
            .min(PROMINENT_MAX_DURATION),
    }
}

impl Arbiter {
    pub fn decision(&self) -> &Decision {
        &self.decision
    }
    pub fn hidden(&self) -> bool {
        self.hidden
    }
    pub fn activity(&self, id: &ActivityId) -> Option<&ActivitySnapshot> {
        self.activities.get(id).map(|a| a.snapshot.as_ref())
    }
    pub(crate) fn enabled(&self, id: &ActivityId) -> bool {
        self.activities
            .get(id)
            .is_some_and(|a| a.resident != Residency::Off)
    }
    pub fn alert(&self, id: &AlertId) -> Option<(&AlertSnapshot, InterruptionLevel)> {
        self.alerts
            .iter()
            .find(|a| &a.snapshot.id == id)
            .map(|a| (a.snapshot.as_ref(), a.level))
    }
    pub fn detached(&self) -> impl Iterator<Item = &ActivitySnapshot> {
        self.activities
            .values()
            .filter(|a| a.detached && a.resident != Residency::Off)
            .map(|a| a.snapshot.as_ref())
    }
    pub fn drain_notices(&mut self) -> impl Iterator<Item = Notice> + '_ {
        self.notices.drain(..)
    }

    pub fn command(&mut self, command: HostCommand, now: Duration) {
        self.expire(now);
        match command {
            HostCommand::Upsert(snapshot) => {
                let previous = self.upsert(snapshot);
                self.publish(&[previous], now);
                return;
            }
            HostCommand::End(id) => {
                self.activities.remove(&id);
            }
            HostCommand::Alert(snapshot) => self.receive_alert(snapshot, now),
            HostCommand::Dismiss(id) => self.alerts.retain(|a| a.snapshot.id != id),
        }
        self.reconcile(now);
    }

    /// Store the snapshot before resolving its saved Placement. The Stage publishes
    /// a single ranking after it knows whether the Activity actually enters the Dock.
    pub(crate) fn upsert(&mut self, snapshot: Box<ActivitySnapshot>) -> PreviousRank {
        let Resolved {
            policy, unknown, ..
        } = resolve(
            &self.policies,
            &snapshot.id,
            &snapshot.channel,
            Kind::Activity,
        );
        if unknown {
            self.warn(&snapshot.id, &snapshot.channel);
        }
        let ChannelPolicy::Activity { resident } = policy else {
            unreachable!()
        };
        let priority = self
            .policies
            .get(&snapshot.id.plugin)
            .and_then(|p| p.priority)
            .unwrap_or(snapshot.priority);
        let old = self.activities.get(&snapshot.id);
        let previous = PreviousRank {
            id: snapshot.id.clone(),
            priority: old.map(|a| a.priority),
            always: old.and_then(Activity::always_priority),
        };
        if let Some(a) = self.activities.get_mut(&snapshot.id) {
            a.snapshot = snapshot;
            a.grace = None;
            a.resident = resident;
            a.priority = priority;
        } else {
            self.arrival += 1;
            self.activities.insert(
                snapshot.id.clone(),
                Activity {
                    snapshot,
                    resident,
                    priority,
                    arrival: self.arrival,
                    detached: false,
                    grace: None,
                },
            );
        }
        previous
    }

    pub(crate) fn publish(&mut self, changed: &[PreviousRank], now: Duration) {
        if let Some(selected) = self.selected_priority()
            && changed.iter().any(|old| {
                let new = self.activities[&old.id].always_priority();
                new > Some(selected) && new > old.always
                    || self.selected.as_ref() == Some(&old.id)
                        && old.priority > Some(selected)
                        && self
                            .activities
                            .values()
                            .any(|a| a.always_priority() > Some(selected))
            })
        {
            self.selected = None;
        }
        self.reconcile(now);
    }

    fn warn(&mut self, id: &ActivityId, channel: &str) {
        self.notices.push(Notice::UndeclaredChannel(ChannelId::new(
            &id.plugin, channel,
        )));
    }

    fn receive_alert(&mut self, snapshot: Box<AlertSnapshot>, now: Duration) {
        let Resolved {
            name,
            policy,
            unknown,
            breaks_hidden,
        } = resolve(&self.policies, &snapshot.id, &snapshot.channel, Kind::Alert);
        let channel: Arc<str> = name.into();
        if unknown {
            self.warn(&snapshot.id, &snapshot.channel);
        }
        let ChannelPolicy::Alert { level, enabled } = policy else {
            unreachable!()
        };
        let existing = self
            .alerts
            .iter()
            .position(|a| a.snapshot.id == snapshot.id);
        if !enabled
            || (self.hidden && !breaks_hidden)
            || (level == InterruptionLevel::Peek && self.decision.expanded.is_some())
        {
            if let Some(i) = existing {
                self.alerts.remove(i);
            }
            self.notices.push(Notice::AlertEnded(
                snapshot.id.clone(),
                AlertEndReason::Suppressed,
            ));
            return;
        }
        let stay = Stay::Queued(duration(&snapshot, level));
        let expires = if let Some(i) = existing {
            let a = &mut self.alerts[i];
            if a.level == level && a.channel == channel {
                a.snapshot = snapshot;
                a.breaks_hidden = breaks_hidden;
                return;
            }
            self.alerts.remove(i).expires
        } else {
            now.saturating_add(snapshot.ttl)
        };
        self.enqueue(Alert {
            snapshot,
            channel,
            level,
            breaks_hidden,
            expires,
            stay,
        });
    }

    fn enqueue(&mut self, alert: Alert) {
        let level = alert.level;
        if level == InterruptionLevel::Peek
            && let Some(i) = self.alerts.iter().position(|a| {
                a.level == level
                    && a.channel == alert.channel
                    && a.snapshot.id.plugin == alert.snapshot.id.plugin
            })
        {
            let old = std::mem::replace(&mut self.alerts[i], alert);
            self.notices.push(Notice::AlertEnded(
                old.snapshot.id.clone(),
                AlertEndReason::Preempted,
            ));
        } else {
            self.alerts.push(alert);
        }
    }

    pub fn configure(&mut self, plugin: Arc<str>, policy: PluginPolicy, now: Duration) {
        self.expire(now);
        let changed = self.apply_policy(plugin, policy);
        self.publish(&changed, now);
    }

    pub(crate) fn apply_policy(
        &mut self,
        plugin: Arc<str>,
        policy: PluginPolicy,
    ) -> Vec<PreviousRank> {
        self.policies.insert(plugin.clone(), policy);
        let mut previous = Vec::new();
        for a in self
            .activities
            .values_mut()
            .filter(|a| a.snapshot.id.plugin == plugin)
        {
            if self.selected.is_some() {
                previous.push(PreviousRank {
                    id: a.snapshot.id.clone(),
                    priority: Some(a.priority),
                    always: a.always_priority(),
                });
            }
            let Resolved { policy, .. } = resolve(
                &self.policies,
                &a.snapshot.id,
                &a.snapshot.channel,
                Kind::Activity,
            );
            if let ChannelPolicy::Activity { resident } = policy {
                a.resident = resident;
            }
            a.priority = self.policies[&plugin]
                .priority
                .unwrap_or(a.snapshot.priority);
        }
        let mut changed = Vec::new();
        for mut a in std::mem::take(&mut self.alerts) {
            if a.snapshot.id.plugin != plugin {
                self.alerts.push(a);
                continue;
            }
            let Resolved {
                name,
                policy,
                breaks_hidden,
                ..
            } = resolve(
                &self.policies,
                &a.snapshot.id,
                &a.snapshot.channel,
                Kind::Alert,
            );
            let ChannelPolicy::Alert { level, enabled } = policy else {
                unreachable!()
            };
            a.breaks_hidden = breaks_hidden;
            if !enabled || self.hidden && !a.breaks_hidden {
                self.notices.push(Notice::AlertEnded(
                    a.snapshot.id.clone(),
                    AlertEndReason::Suppressed,
                ));
                continue;
            }
            let moved = level != a.level || a.channel.as_ref() != name;
            a.channel = name.into();
            if moved {
                a.stay = Stay::Queued(duration(&a.snapshot, level));
                a.level = level;
                changed.push(a);
            } else {
                self.alerts.push(a);
            }
        }
        for a in changed {
            self.enqueue(a);
        }

        previous
    }

    pub fn reload(&mut self, plugin: &str, now: Duration) {
        self.expire(now);
        for a in self
            .activities
            .values_mut()
            .filter(|a| a.snapshot.id.plugin.as_ref() == plugin)
        {
            a.grace = Some(now.saturating_add(Duration::from_secs(1)));
        }
        self.alerts
            .retain(|a| a.snapshot.id.plugin.as_ref() != plugin);
        self.reconcile(now);
    }

    pub fn unload(&mut self, plugin: &str, now: Duration) {
        self.expire(now);
        self.activities.retain(|id, _| id.plugin.as_ref() != plugin);
        self.alerts
            .retain(|a| a.snapshot.id.plugin.as_ref() != plugin);
        self.reconcile(now);
    }

    pub fn set_hidden(&mut self, hidden: bool, now: Duration) {
        self.expire(now);
        self.hidden = hidden;
        if hidden {
            self.user_expanded = None;
            self.selected = None;
            self.return_at = None;
            self.alerts.retain(|a| {
                if !a.breaks_hidden {
                    self.notices.push(Notice::AlertEnded(
                        a.snapshot.id.clone(),
                        AlertEndReason::Suppressed,
                    ));
                }
                a.breaks_hidden
            });
        }
        self.reconcile(now);
    }

    pub fn set_detached(&mut self, id: &ActivityId, detached: bool, now: Duration) {
        self.expire(now);
        self.park(id, detached);
        self.reconcile(now);
    }

    pub(crate) fn park(&mut self, id: &ActivityId, detached: bool) {
        let selected = self.selected_priority();
        if let Some(a) = self.activities.get_mut(id) {
            let returning = a.detached && !detached;
            a.detached = detached;
            if returning && selected.is_some() && a.always_priority() > selected {
                self.selected = None;
            }
        }
    }

    fn ranked(&self) -> Vec<&Activity> {
        let mut ranked: Vec<_> = self
            .activities
            .values()
            .filter(|a| !a.detached && a.resident != Residency::Off)
            .collect();
        ranked.sort_unstable_by_key(|a| std::cmp::Reverse((a.priority, a.arrival)));
        ranked
    }

    fn selected_priority(&self) -> Option<u8> {
        self.activities
            .get(self.selected.as_ref()?)
            .map(|a| a.priority)
    }

    pub fn rotate(&mut self, reverse: bool, now: Duration) {
        self.expire(now);
        if self.hidden
            || self.decision.expanded.is_some()
            || matches!(self.decision.primary, Some(Owner::Alert(_)))
            || self.wheel_at.is_some_and(|at| now < at)
        {
            return;
        }
        self.wheel_at = Some(now.saturating_add(Duration::from_millis(140)));
        self.select_next(reverse, now);
    }

    fn select_next(&mut self, reverse: bool, now: Duration) {
        let ranked = self.ranked();
        if ranked.is_empty() {
            return;
        }
        let current = ranked.iter().position(|a| {
            self.decision.primary.as_ref() == Some(&Owner::Activity(a.snapshot.id.clone()))
        });
        let i = match (current, reverse) {
            (None, false) => 0,
            (None, true) => ranked.len() - 1,
            (Some(i), false) => (i + 1) % ranked.len(),
            (Some(i), true) => (i + ranked.len() - 1) % ranked.len(),
        };
        let only_on_demand =
            current.is_some() && ranked.len() == 1 && ranked[i].resident == Residency::OnDemand;
        let natural = ranked.iter().find(|a| a.resident == Residency::Always);
        self.selected = (!only_on_demand
            && natural.is_none_or(|a| a.snapshot.id != ranked[i].snapshot.id))
        .then(|| ranked[i].snapshot.id.clone());
        self.return_at = None;
        self.dock_inside = true;
        self.reconcile(now);
    }

    pub fn dock_hover(&mut self, inside: bool, now: Duration) {
        self.expire(now);
        self.dock_inside = inside;
        self.update_return(now);
    }

    fn update_return(&mut self, now: Duration) {
        let dock_expanded = match &self.decision.expanded {
            Some(Owner::Activity(id)) => self.activities.get(id).is_some_and(|a| !a.detached),
            Some(Owner::Alert(_)) => true,
            None => false,
        };
        if !self.dock_inside
            && !dock_expanded
            && self
                .selected
                .as_ref()
                .and_then(|id| self.activities.get(id))
                .is_some_and(|a| a.resident == Residency::OnDemand)
        {
            self.return_at
                .get_or_insert(now.saturating_add(ON_DEMAND_LEAVE_DELAY));
        } else {
            self.return_at = None;
        }
    }

    pub fn banner_hover(&mut self, inside: bool, now: Duration) {
        self.expire(now);
        if let Some(a) = self
            .alerts
            .iter_mut()
            .find(|a| a.level == InterruptionLevel::Banner && a.active())
        {
            match (a.stay, inside) {
                (Stay::Until(at), true) => a.stay = Stay::Paused(at.saturating_sub(now)),
                (Stay::Paused(left), false) => {
                    a.stay = Stay::Until(now.saturating_add(left.max(HOVER_RESUME_FLOOR)))
                }
                _ => {}
            }
        }
    }

    pub fn click_primary(&mut self, now: Duration) {
        self.expire(now);
        if matches!(self.decision.expanded, Some(Owner::Alert(_))) {
            self.close(now);
        } else {
            match self.decision.primary.clone() {
                Some(Owner::Activity(id)) => self.click_activity(&id, now),
                Some(Owner::Alert(id)) => self.finish(&id, AlertEndReason::User, now),
                None if !self.hidden => self.select_next(false, now),
                None => {}
            }
        }
    }

    pub fn click_activity(&mut self, id: &ActivityId, now: Duration) {
        self.expire(now);
        if self.decision.primary == Some(Owner::Activity(id.clone()))
            && matches!(self.decision.expanded, Some(Owner::Alert(_)))
        {
            self.close(now);
            return;
        }
        if self.hidden
            || self
                .alerts
                .iter()
                .any(|a| a.level == InterruptionLevel::Prominent && a.active())
        {
            return;
        }
        if self.user_expanded.as_ref() == Some(id) {
            self.close(now);
            return;
        }
        let visible = self.decision.primary == Some(Owner::Activity(id.clone()))
            || self.decision.minimal.as_ref() == Some(id)
            || self
                .activities
                .get(id)
                .is_some_and(|a| a.detached && a.resident != Residency::Off);
        if visible {
            self.user_expanded = Some(id.clone());
            self.reconcile(now);
        }
    }

    pub fn close(&mut self, now: Duration) {
        self.expire(now);
        if let Some(Owner::Alert(id)) = self.decision.expanded.clone() {
            self.finish(&id, AlertEndReason::User, now);
        } else {
            self.user_expanded = None;
            self.reconcile(now);
        }
    }

    pub(crate) fn finish(&mut self, id: &AlertId, reason: AlertEndReason, now: Duration) {
        if let Some(i) = self.alerts.iter().position(|a| &a.snapshot.id == id) {
            self.alerts.remove(i);
            self.notices.push(Notice::AlertEnded(id.clone(), reason));
        }
        self.reconcile(now);
    }

    pub fn next_deadline(&self) -> Option<Duration> {
        self.alerts
            .iter()
            .filter_map(Alert::deadline)
            .chain(self.activities.values().filter_map(|a| a.grace))
            .chain(self.return_at)
            .min()
    }

    pub fn expire(&mut self, now: Duration) {
        while let Some(at) = self.next_deadline().filter(|at| *at <= now) {
            self.activities.retain(|_, a| a.grace != Some(at));
            if self.return_at == Some(at) {
                self.return_at = None;
                self.selected = None;
            }
            self.alerts.retain(|a| {
                if a.deadline() != Some(at) {
                    return true;
                }
                let reason = if a.active() {
                    AlertEndReason::Timeout
                } else {
                    AlertEndReason::Expired
                };
                self.notices
                    .push(Notice::AlertEnded(a.snapshot.id.clone(), reason));
                false
            });
            self.decide(at);
        }
    }

    fn reconcile(&mut self, now: Duration) {
        self.decide(now);
        // A just-promoted Alert can have zero remaining stay. Drain this instant
        // before publishing either layer, including cascades of zero-duration Alerts.
        self.expire(now);
    }

    fn decide(&mut self, now: Duration) {
        let residency = self
            .selected
            .as_ref()
            .and_then(|id| self.activities.get(id))
            .filter(|a| !a.detached)
            .map(|a| a.resident);
        if matches!(residency, None | Some(Residency::Off)) {
            self.selected = None;
        }
        if residency != Some(Residency::OnDemand) {
            self.return_at = None;
        }
        let ranked = self.ranked();
        let mut always = ranked
            .iter()
            .filter(|a| a.resident == Residency::Always)
            .map(|a| &a.snapshot.id);
        let natural = always.clone().next();
        let resume_ranking = self.selected.as_ref().is_some_and(|id| natural == Some(id));
        let primary = self.selected.clone().or_else(|| always.next().cloned());
        let minimal = always.find(|id| Some(*id) != primary.as_ref()).cloned();
        if resume_ranking {
            self.selected = None;
        }
        self.user_expanded = self.user_expanded.take().filter(|id| {
            primary.as_ref() == Some(id)
                || minimal.as_ref() == Some(id)
                || self
                    .activities
                    .get(id)
                    .is_some_and(|a| a.detached && a.resident != Residency::Off)
        });
        let prominent = self
            .alerts
            .iter()
            .any(|a| a.level == InterruptionLevel::Prominent);
        if prominent {
            self.user_expanded = None;
        }
        let blocked = prominent || self.user_expanded.is_some();
        if blocked {
            for a in self
                .alerts
                .iter_mut()
                .filter(|a| a.level == InterruptionLevel::Banner && a.active())
            {
                a.stay = Stay::Queued(a.stay.remaining(now));
            }
        }
        self.alerts.retain(|a| {
            if a.level == InterruptionLevel::Banner && !a.active() && a.expires <= now && blocked {
                self.notices.push(Notice::AlertEnded(
                    a.snapshot.id.clone(),
                    AlertEndReason::Expired,
                ));
                false
            } else {
                true
            }
        });
        let expanded = if let Some(id) = &self.user_expanded {
            Some(Owner::Activity(id.clone()))
        } else {
            let level = if prominent {
                InterruptionLevel::Prominent
            } else {
                InterruptionLevel::Banner
            };
            self.activate_first(level, now).map(Owner::Alert)
        };
        let peek = if expanded.is_some() {
            self.alerts.retain(|a| {
                if a.level != InterruptionLevel::Peek {
                    return true;
                }
                self.notices.push(Notice::AlertEnded(
                    a.snapshot.id.clone(),
                    AlertEndReason::Suppressed,
                ));
                false
            });
            None
        } else {
            self.activate_first(InterruptionLevel::Peek, now)
        };
        self.decision = Decision {
            primary: if self.hidden && expanded.is_none() {
                None
            } else {
                peek.map(Owner::Alert)
                    .or_else(|| primary.map(Owner::Activity))
            },
            minimal: if self.hidden { None } else { minimal },
            expanded,
        };
        self.update_return(now);
    }

    fn activate_first(&mut self, level: InterruptionLevel, now: Duration) -> Option<AlertId> {
        let a = self.alerts.iter_mut().find(|a| a.level == level)?;
        if let Stay::Queued(left) = a.stay {
            a.stay = Stay::Until(now.saturating_add(left));
        }
        Some(a.snapshot.id.clone())
    }
}
