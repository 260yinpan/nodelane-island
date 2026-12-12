use super::*;

impl<M: TextMeasurer> Stage<M> {
    pub(super) fn return_to_dock(&mut self, group: GroupId) {
        let Some(saved) = self.placements.remove(&group) else {
            return;
        };
        if matches!(&self.arbiter.decision().expanded, Some(Owner::Activity(id)) if saved.members.contains(id))
        {
            self.arbiter.close(self.now);
            self.stationary_click = None;
        }
        // A Segment torn out under capture still belongs to the saved group
        // until release. Its captured Blob must take part in the same return.
        let torn = self
            .drag
            .take_if(|d| d.members.iter().any(|id| saved.members.contains(id)));
        self.arbiter.insert_in_dock(&saved.members, None);
        for id in std::iter::once(group).chain(torn.map(|drag| drag.id).filter(|id| *id != group)) {
            if let Some(body) = self.body_mut(&BlobId::Anchor(Anchor::Detached(id)))
                && body.presence != Presence::Retiring
            {
                body.merge_into = Some(Anchor::Dock);
            }
        }
        self.update_parking();
        self.publish_placements();
        self.sync(None);
    }

    pub(super) fn publish_placements(&mut self) {
        self.events.push(StageEvent::Placements(
            self.placements.values().cloned().collect(),
        ));
    }

    pub(super) fn new_group(&mut self) -> GroupId {
        self.order += 1;
        GroupId(self.order)
    }

    pub(super) fn restore_group(&mut self, mut group: DetachedGroup) {
        let mut seen = std::collections::HashSet::new();
        group.members.retain(|id| seen.insert(id.clone()));
        if group.members.is_empty() {
            return;
        }
        let key = self
            .placements
            .iter()
            .find(|(_, p)| p.members == group.members)
            .map(|(&k, _)| k)
            .unwrap_or_else(|| self.new_group());
        self.remove_saved_members(&group.members);
        self.placements.insert(key, group);
    }

    pub(super) fn remove_saved_members(&mut self, members: &[ActivityId]) {
        self.placements.retain(|_, group| {
            group.members.retain(|id| !members.contains(id));
            !group.members.is_empty()
        });
    }

    pub(super) fn dock_zone(&self) -> Rect {
        self.body(&BlobId::Anchor(Anchor::Dock))
            .filter(|b| b.owner.is_some() && b.hidden.target > 0.)
            .map_or_else(
                || self.viewport.dock_zone(),
                |b| b.contour(self.reduced).rect().outset(16.),
            )
    }

    pub(super) fn update_parking(&mut self) {
        if self
            .drag
            .as_ref()
            .is_some_and(|d| !d.members.iter().any(|id| self.arbiter.enabled(id)))
        {
            self.drag = None;
        }
        if let Some(d) = &self.drag
            && let Some(p) = self.parks.get_mut(&d.id)
        {
            p.members = d
                .members
                .iter()
                .filter(|id| self.arbiter.enabled(id))
                .cloned()
                .collect();
        }
        let mut groups: Vec<_> = self
            .placements
            .iter()
            .map(|(&k, g)| {
                let active: Vec<_> = g
                    .members
                    .iter()
                    .filter(|id| {
                        self.arbiter.enabled(id)
                            && self.drag.as_ref().is_none_or(|d| !d.members.contains(id))
                    })
                    .cloned()
                    .collect();
                (k, g.placement, active)
            })
            .filter(|(_, _, m)| !m.is_empty())
            .collect();
        groups.sort_by_key(|(id, ..)| self.parks.get(id).map_or(u64::MAX, |p| p.reservation));
        self.parks.retain(|id, _| {
            self.drag.as_ref().is_some_and(|d| d.id == *id) || groups.iter().any(|(k, ..)| k == id)
        });
        let old: Vec<_> = self.arbiter.detached().map(|a| a.id.clone()).collect();
        for id in old {
            self.arbiter.park(&id, false);
        }
        for id in groups
            .iter()
            .flat_map(|(_, _, m)| m)
            .chain(self.drag.iter().flat_map(|d| &d.members))
        {
            self.arbiter.park(id, true);
        }
        self.arbiter.reconcile(self.now);
        let dock = self.owners(Anchor::Dock);
        let zone = if dock.is_empty() {
            self.viewport.dock_zone()
        } else {
            let (_, size) = self.capsule(Anchor::Dock, dock, None);
            Rect::around(self.viewport.dock(), size).outset(16.)
        };
        let mut resting = Vec::new();
        let mut changed = Vec::new();
        for (key, placement, members) in groups {
            let owners = members.iter().cloned().map(Owner::Activity).collect();
            let (_, size) = self.capsule(Anchor::Detached(key), owners, None);
            let request = (self.viewport, placement);
            if let Some(park) = self.parks.get_mut(&key)
                && park.requested == Some(request)
                && park.size == size
                && clamp_outside(self.viewport, zone, park.center, size, &resting)
                    == Some(park.center)
            {
                park.members = members;
                resting.push(Rect::around(park.center, size));
            } else {
                changed.push((key, request, members, size));
            }
        }
        for (key, request, members, size) in changed {
            let wanted = self.viewport.restore(request.1);
            if let Some(center) = clamp_outside(self.viewport, zone, wanted, size, &resting) {
                resting.push(Rect::around(center, size));
                self.order += 1;
                let park = self.parks.entry(key).or_insert_with(|| Park {
                    members: Vec::new(),
                    size,
                    center,
                    requested: None,
                    flight: Flight::Queued,
                    reservation: self.order,
                    order: self.order,
                });
                park.center = center;
                park.size = size;
                park.requested = Some(request);
                park.members = members;
            } else {
                self.parks.remove(&key);
                for id in members {
                    self.arbiter.park(&id, false);
                }
            }
        }
        self.focus.retain(|a, _| match a {
            Anchor::Dock => true,
            Anchor::Detached(id) => self.parks.contains_key(id),
        });
        self.start_restores();
        self.arbiter.reconcile(self.now);
    }

    fn start_restores(&mut self) -> bool {
        let restoring = self
            .parks
            .values()
            .filter(|p| p.flight == Flight::Restoring)
            .count();
        let mut started = false;
        for _ in restoring..4 {
            let Some(p) = self
                .parks
                .values_mut()
                .filter(|p| p.flight == Flight::Queued)
                .min_by_key(|p| p.reservation)
            else {
                break;
            };
            p.flight = Flight::Restoring;
            started = true;
        }
        started
    }

    pub(super) fn finish_flights(&mut self) {
        let mut changed = false;
        if let Some(d) = &mut self.drag
            && d.minimal
            && self
                .bodies
                .iter()
                .any(|b| b.id == BlobId::Anchor(Anchor::Detached(d.id)) && !b.bridge.connected)
        {
            d.minimal = false;
            changed = true;
        }
        for (&id, p) in &mut self.parks {
            if matches!(p.flight, Flight::Restoring | Flight::Release)
                && self
                    .bodies
                    .iter()
                    .any(|b| b.id == BlobId::Anchor(Anchor::Detached(id)) && b.geom.settled())
            {
                p.flight = Flight::Parked;
                self.order += 1;
                p.order = self.order;
                changed = true;
            }
        }
        let mut handoff = false;
        for i in 0..self.bodies.len() {
            let b = &self.bodies[i];
            if let Some(a) = b.merge_into
                && b.geom.settled()
                && self
                    .body(&BlobId::Anchor(a))
                    .is_none_or(|b| b.geom.settled())
            {
                let b = &mut self.bodies[i];
                b.merge_into = None;
                b.opacity.snap(0.);
                b.bridge_motion = BridgeMotion::Resting;
                handoff = true;
            }
        }
        if self.start_restores() || changed || handoff {
            self.sync_content(None, handoff.then_some(self.now));
        }
    }
}
