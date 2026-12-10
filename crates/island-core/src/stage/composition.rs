use super::*;

impl<M: TextMeasurer> Stage<M> {
    pub(super) fn layout(&mut self, owner: &Owner, form: Form, peer: LayoutPeer) -> Arc<Layout> {
        let key = LayoutKey {
            owner: owner.clone(),
            form,
            peer,
        };
        if let Some(layout) = self.cache.get(&key) {
            return layout.clone();
        }
        if let LayoutPeer::Match(other) = peer {
            let base = self.layout(owner, form, LayoutPeer::None);
            let scoped = if base.has_keyed_media() {
                let other = self.layout(owner, other, LayoutPeer::None);
                base.scoped_to(&other).map(Arc::new)
            } else {
                None
            };
            let layout = scoped.unwrap_or(base);
            self.cache.insert(key, layout.clone());
            return layout;
        }
        let expanded = if let LayoutPeer::Omit(tier) = peer {
            Some(self.layout(owner, Form::Expanded(tier), LayoutPeer::Match(form)))
        } else {
            None
        };
        let v = match owner {
            Owner::Activity(id) => {
                &self
                    .arbiter
                    .activity(id)
                    .expect("visible Activity has a snapshot")
                    .views
            }
            Owner::Alert(id) => {
                &self
                    .arbiter
                    .alert(id)
                    .expect("visible Alert has a snapshot")
                    .0
                    .views
            }
        };
        let prune = expanded.as_deref();
        let width = self.viewport.monitor.width;
        let alert = matches!(owner, Owner::Alert(_));
        let layout = Arc::new(match form {
            // Expanded reserves 32 DIP on the monitor and 8 DIP per work-area edge.
            Form::Expanded(tier) => layout::expanded_layout(
                v,
                tier,
                width.min(self.viewport.work.width + 16.),
                alert,
                &self.measurer,
            ),
            Form::Compact(dual) => layout::compact(v, width, dual, prune, alert, &self.measurer),
            Form::Minimal => layout::minimal(v, prune, &self.measurer),
        });
        self.cache.insert(key, layout.clone());
        layout
    }

    fn accent(&self, owner: &Owner) -> Color {
        match owner {
            Owner::Activity(id) => self.arbiter.activity(id).and_then(|a| a.accent),
            Owner::Alert(id) => self.arbiter.alert(id).and_then(|(a, _)| a.accent),
        }
        .unwrap_or(Color::ACCENT_DEFAULT)
        .guarded_accent()
    }

    fn targets(&mut self) -> Vec<Target> {
        let d = self.arbiter.decision().clone();
        let held = self
            .drag
            .as_ref()
            .filter(|d| d.minimal)
            .map(|d| d.primary_width);
        let dual = d.minimal.is_some() || held.is_some();
        let expanded = d.expanded.as_ref().map(|owner| {
            let (a, t, stroke) = match owner {
                Owner::Alert(id) => {
                    let (a, level) = self.arbiter.alert(id).expect("active Alert");
                    if level == InterruptionLevel::Prominent {
                        (Anchor::Primary, ExpandedTier::Xl, Some(self.accent(owner)))
                    } else {
                        (Anchor::Primary, a.views.expanded.size.into(), None)
                    }
                }
                Owner::Activity(id) => {
                    let a = if d.primary.as_ref() == Some(owner) {
                        Anchor::Primary
                    } else if d.minimal.as_ref() == Some(id) {
                        Anchor::Minimal
                    } else {
                        Anchor::Detached(id.clone())
                    };
                    (
                        a,
                        self.arbiter
                            .activity(id)
                            .expect("active Activity")
                            .views
                            .expanded
                            .size
                            .into(),
                        None,
                    )
                }
            };
            (a, t, stroke, owner.clone())
        });
        let mut anchors = vec![(Anchor::Primary, d.primary.clone(), Form::Compact(dual))];
        if held.is_none()
            && let Some(id) = d.minimal
        {
            anchors.push((Anchor::Minimal, Some(Owner::Activity(id)), Form::Minimal));
        }
        for a in self.arbiter.detached() {
            if let Some(park) = self.parks.get(&a.id)
                && park.flight != Flight::Queued
            {
                let minimal = self
                    .drag
                    .as_ref()
                    .is_some_and(|d| d.id == a.id && d.minimal);
                anchors.push((
                    Anchor::Detached(a.id.clone()),
                    Some(Owner::Activity(a.id.clone())),
                    if minimal {
                        Form::Minimal
                    } else {
                        Form::Compact(false)
                    },
                ));
            }
        }
        let mut targets = Vec::new();
        let dock = self.viewport.dock();
        let mut primary_width = 0.;
        for (a, owner, form) in anchors {
            let attachment = expanded.as_ref().filter(|(anchor, ..)| *anchor == a);
            let base = if let Some(o) = &owner {
                let peer = match o {
                    Owner::Activity(id) => LayoutPeer::Match(Form::Expanded(
                        self.arbiter
                            .activity(id)
                            .expect("visible Activity")
                            .views
                            .expanded
                            .size
                            .into(),
                    )),
                    Owner::Alert(_) => LayoutPeer::None,
                };
                self.layout(o, form, peer)
            } else {
                let mut idle = Layout::default();
                idle.size = Size::new(96., 24.);
                idle.radius = 12.;
                Arc::new(idle)
            };
            if a == Anchor::Primary {
                primary_width = held.unwrap_or(base.size.width);
            }
            let center = match &a {
                Anchor::Primary => Point::new(
                    dock.x - if dual { 22. } else { 0. },
                    self.viewport.work.y + 8. + base.size.height * 0.5,
                ),
                Anchor::Minimal => Point::new(dock.x + primary_width * 0.5 + 5., dock.y),
                Anchor::Detached(id) => self.parks[id].center,
            };
            let migration = attachment.filter(|(_, _, _, expanded_owner)| {
                matches!(expanded_owner, Owner::Activity(_))
                    && Some(expanded_owner) == owner.as_ref()
            });
            let layout = if let Some((_, tier, _, o)) = migration {
                self.layout(o, form, LayoutPeer::Omit(*tier))
            } else {
                base
            };
            let rect = Rect::around(center, layout.size);
            let park = if let Anchor::Detached(id) = &a {
                self.parks.get(id)
            } else {
                None
            };
            let rank = if attachment.is_some() {
                3
            } else {
                match park.map(|p| p.flight) {
                    Some(Flight::Drag) => 2,
                    Some(Flight::Restoring | Flight::Release) => 1,
                    _ => 0,
                }
            };
            let absorbed = attachment.is_some()
                && (owner.is_none() || migration.is_some())
                && !layout.has_elements()
                && (matches!(a, Anchor::Detached(_)) || !dual);
            targets.push(Target {
                id: BlobId::Anchor(a.clone()),
                owner: owner.clone(),
                layout,
                rect,
                absorbed,
                anchor: attachment.is_some(),
                z: (rank, park.map_or(0, |p| p.order)),
                stroke: None,
                accent: owner
                    .as_ref()
                    .map_or(Color::ACCENT_DEFAULT, |o| self.accent(o)),
            });
            if let Some((_, tier, stroke, expanded_owner)) = attachment {
                let layout = self.layout(
                    expanded_owner,
                    Form::Expanded(*tier),
                    LayoutPeer::Match(form),
                );
                let rect = self.viewport.expanded_rect(rect, layout.size, absorbed);
                targets.push(Target {
                    id: BlobId::Expanded(a),
                    owner: Some(expanded_owner.clone()),
                    layout,
                    rect,
                    absorbed: false,
                    anchor: false,
                    z: (4, 0),
                    stroke: *stroke,
                    accent: self.accent(expanded_owner),
                });
            }
        }
        targets
    }

    fn create_body(&mut self, target: &Target) {
        let primary = BlobId::Anchor(Anchor::Primary);
        let anchor = match &target.id {
            BlobId::Expanded(a) => BlobId::Anchor(a.clone()),
            _ => primary.clone(),
        };
        let source = self.body(&anchor);
        let mut geom = source.map_or_else(
            || BoxMotion::new(target.rect, target.layout.radius),
            |b| b.geom,
        );
        match target.id {
            BlobId::Anchor(Anchor::Minimal) => {
                let center = Point::new(geom.x.value + geom.width.value * 0.5 - 17., geom.y.value);
                geom = BoxMotion::new(Rect::around(center, Size::new(34., 34.)), 17.);
            }
            BlobId::Anchor(Anchor::Detached(_)) => {
                geom = BoxMotion::new(
                    Rect::around(geom.center(), target.layout.size),
                    target.layout.radius,
                );
            }
            _ => {}
        }
        let shadow = source.map_or(0., |b| b.shadow.value);
        let mut body = Body::new(target.id.clone(), geom, shadow);
        if let Some(source) = source
            && matches!(target.id, BlobId::Expanded(_))
        {
            body.scale = source.scale;
            body.scale_x = source.scale_x;
            body.nudge = source.nudge;
            body.hidden = source.hidden;
        }
        self.bodies.push(body);
    }

    fn apply_target(&mut self, target: &Target, dock_shape: Preset) {
        let primary = BlobId::Anchor(Anchor::Primary);
        let existed = self.body(&target.id).is_some();
        if !existed {
            self.create_body(target);
        }
        let hidden = self.arbiter.hidden();
        let interrupt = self.arbiter.decision().expanded.is_some();
        let shown = (!hidden
            || interrupt
                && matches!(
                    target.id,
                    BlobId::Anchor(Anchor::Primary) | BlobId::Expanded(Anchor::Primary)
                ))
            && (target.id != primary || target.owner.is_some() || self.idle_visible);
        let flight = match &target.id {
            BlobId::Anchor(Anchor::Detached(id)) => self.parks.get(id).map(|p| p.flight),
            _ => None,
        };
        let now = self.now;
        let b = self.body_mut(&target.id).expect("target has a Body");
        let was_anchor = b.in_expansion;
        let old_presence = b.presence;
        let old_geom = b.geom.target_rect();
        let old_owner = b.owner.clone();
        let geometry_changed =
            old_geom != target.rect || b.geom.radius.target != target.layout.radius;
        let expanded = matches!(target.id, BlobId::Expanded(_));
        let shape = if flight == Some(Flight::Restoring) {
            Preset::MORPH_ELASTIC
        } else if expanded {
            if !existed || old_presence == Presence::Retiring {
                Preset::MORPH_EXPAND
            } else {
                Preset::MORPH_RETARGET
            }
        } else if target.anchor && !was_anchor {
            Preset::MORPH_EXPAND
        } else if was_anchor && !target.anchor {
            Preset::MORPH_COLLAPSE
        } else if flight == Some(Flight::Drag) && geometry_changed {
            Preset::MORPH_ELASTIC
        } else {
            dock_shape
        };
        if geometry_changed
            || b.owner != target.owner
            || old_presence == Presence::Retiring
            || !existed
        {
            b.shape = shape;
            b.geom.target(target.rect, target.layout.radius);
        }
        b.position = match flight {
            Some(Flight::Drag) => Preset::DRAG,
            Some(Flight::Release) => Preset::MORPH_RETARGET,
            _ => b.shape,
        };
        if target.id == primary && old_owner.is_some() && target.owner.is_none() && !target.anchor {
            b.wait_shape = Some(now.saturating_add(Duration::from_millis(20)));
        } else if target.owner.is_some() || target.anchor {
            b.wait_shape = None;
        }
        b.owner = target.owner.clone();
        b.presence = if target.absorbed {
            Presence::Absorbed
        } else {
            Presence::Live
        };
        b.opacity.target = if target.absorbed { 0. } else { 1. };
        b.in_expansion = target.anchor || expanded;
        b.hidden.target = if shown { 1. } else { 0. };
        if !existed && !shown {
            b.hidden.snap(0.);
        }
        b.exponent.target = if expanded { 3.6 } else { 2. };
        b.z = target.z;
        b.stroke = target.stroke;
        b.dock_motion = match flight {
            Some(Flight::Restoring | Flight::Drag) => DockMotion::Stretching,
            Some(Flight::Release) => DockMotion::Flying,
            _ => DockMotion::Resting,
        };
        b.shadow.target = if expanded {
            2.
        } else if flight == Some(Flight::Drag) {
            1.5
        } else if target.owner.is_none() {
            0.
        } else {
            1.
        };
    }

    fn retire_bodies(&mut self, targets: &[Target]) {
        let primary = BlobId::Anchor(Anchor::Primary);
        let primary_target = targets
            .iter()
            .find(|t| t.id == primary)
            .expect("Dock always has a primary position");
        for b in &mut self.bodies {
            if targets.iter().any(|t| t.id == b.id) {
                continue;
            }
            let new_exit = b.presence != Presence::Retiring;
            b.presence = Presence::Retiring;
            b.in_expansion = false;
            b.dock_motion = DockMotion::Resting;
            b.dirty |= new_exit;
            b.z.0 = 0;
            b.opacity.target = 0.;
            match &b.id {
                BlobId::Expanded(a) => {
                    let anchor = targets
                        .iter()
                        .find(|t| t.id == BlobId::Anchor(a.clone()))
                        .unwrap_or(primary_target);
                    b.geom.target(anchor.rect, anchor.layout.radius);
                    b.exponent.target = 2.;
                    b.shape = Preset::MORPH_COLLAPSE;
                }
                BlobId::Anchor(Anchor::Minimal) => {
                    let center = Point::new(
                        primary_target.rect.right() - 17.,
                        primary_target.rect.midpoint().y,
                    );
                    b.geom
                        .target(Rect::around(center, Size::new(34., 34.)), 17.);
                    b.shape = Preset::MORPH_MERGE;
                }
                BlobId::Anchor(Anchor::Detached(id)) => {
                    if self.arbiter.enabled(id) && !self.parks.contains_key(id) {
                        b.dock_motion = DockMotion::Flying;
                        b.z.0 = 1;
                        let destination = targets
                            .iter()
                            .find(|t| t.id.dock() && t.owner == b.owner)
                            .unwrap_or(primary_target);
                        b.geom.target(destination.rect, destination.layout.radius);
                        b.shape = Preset::MORPH_MERGE;
                    } else if new_exit {
                        b.scale.target = 0.60;
                        b.shape = Preset::CONTENT;
                    }
                }
                _ => {}
            }
            b.position = b.shape;
        }
    }
    pub(super) fn discard_expansion(&mut self) {
        self.bodies.retain(|b| !matches!(b.id, BlobId::Expanded(_)));
        self.content.discard_expansion();
    }

    pub(super) fn sync(&mut self, wheel: bool) {
        self.cache.retain(|k, _| match &k.owner {
            Owner::Activity(id) => self.arbiter.activity(id).is_some(),
            Owner::Alert(id) => self.arbiter.alert(id).is_some(),
        });
        if self.concealed() {
            self.last_targets.clear();
            self.collapse_at = None;
            self.hover_at = None;
            self.entered_expanded = false;
            self.content.retain_hidden_owners(&self.arbiter);
            for b in &mut self.bodies {
                b.hidden.target = 0.;
                b.wait_shape = None;
                if matches!(b.id, BlobId::Expanded(_)) {
                    b.presence = Presence::Retiring;
                }
            }
            self.rebuild_frame();
            self.collect_notices();
            return;
        }
        // A fullscreen exception starts from its own anchor, including when two
        // prominent Alerts meet at the same deadline without a visible Hidden frame.
        if self.bodies.iter().any(|b| {
            matches!(b.id, BlobId::Expanded(_))
                && (b.hidden.target == 0.
                    || self.arbiter.hidden() && b.owner != self.arbiter.decision().expanded)
        }) {
            self.discard_expansion();
        }
        let fullscreen = self.arbiter.hidden();
        if fullscreen {
            self.content.fullscreen_alert(self.arbiter.decision());
        }
        let targets = self.targets();
        if targets == self.last_targets && !wheel {
            self.feedback();
            self.collect_notices();
            return;
        }
        // Background snapshots stay current through a fullscreen exception,
        // without submitting the two visible Blobs again.
        let visible_changed = !fullscreen
            || !targets.iter().filter(|t| t.id.fullscreen_visible()).eq(self
                .last_targets
                .iter()
                .filter(|t| t.id.fullscreen_visible()));
        let primary = BlobId::Anchor(Anchor::Primary);
        let dual = self.arbiter.decision().minimal.is_some()
            || self.drag.as_ref().is_some_and(|d| d.minimal);
        let old_expanded = self
            .bodies
            .iter()
            .find(|b| matches!(b.id, BlobId::Expanded(_)) && b.presence == Presence::Live)
            .map(|b| (b.id.clone(), b.owner.clone()));
        let new_expanded = targets
            .iter()
            .find(|t| matches!(t.id, BlobId::Expanded(_)))
            .map(|t| (t.id.clone(), t.owner.clone()));
        if new_expanded != old_expanded {
            self.collapse_at = None;
            self.entered_expanded = false;
        }
        let old_owner = self.body(&primary).and_then(|b| b.owner.as_ref());
        let new_owner = targets
            .iter()
            .find(|t| t.id == primary)
            .and_then(|t| t.owner.as_ref());
        let peek = old_owner != new_owner
            && (matches!(old_owner, Some(Owner::Alert(_)))
                || matches!(new_owner, Some(Owner::Alert(_))));
        let dock_shape = if peek || wheel {
            Preset::MORPH_RETARGET
        } else if dual != self.last_dual {
            if dual {
                Preset::MORPH_ELASTIC
            } else {
                Preset::MORPH_MERGE
            }
        } else if old_owner.is_none() && new_owner.is_some() {
            Preset::MORPH_ELASTIC
        } else if old_owner.is_some() && new_owner.is_none() {
            Preset::MORPH_MERGE
        } else {
            Preset::MORPH_RETARGET
        };
        self.last_dual = dual;
        let mut plans = Vec::new();
        for target in &targets {
            let ink_changed = !self.last_targets.iter().any(|old| {
                old.id == target.id
                    && old.owner == target.owner
                    && old.accent == target.accent
                    && old.layout == target.layout
            });
            self.apply_target(target, dock_shape);
            if ink_changed {
                let b = self.body_mut(&target.id).expect("target has a Body");
                b.content_revision = b.content_revision.wrapping_add(1);
            }
            if !self.last_targets.iter().any(|old| old == target) {
                self.body_mut(&target.id).expect("target has a Body").dirty = true;
            }
            if let Some(owner) = &target.owner {
                plans.push(ContentPlan {
                    blob: &target.id,
                    owner,
                    layout: &target.layout,
                    accent: target.accent,
                });
            }
        }
        self.retire_bodies(&targets);
        self.content
            .sync(&plans, &self.bodies, self.now, self.reduced, wheel || peek);
        self.last_targets = targets;
        scene::bridges(&mut self.bodies, self.reduced, 0.);
        self.rebuild_frame();
        self.dirty |= visible_changed;
        self.track_pointer();
        self.feedback();
        self.collect_notices();
    }
}
