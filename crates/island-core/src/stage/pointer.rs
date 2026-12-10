use super::*;

impl<M: TextMeasurer> Stage<M> {
    /// Hit the live SDF and the topmost visible Button in the same frame.
    pub fn hit_test(&self, p: Point) -> Option<Hit> {
        let b = self.frame.hit(p)?;
        let mut button = None;
        if let Some(body) = self.body(&b.id) {
            self.content.draw(body, self.reduced, |cmd| {
                if cmd.interactive
                    && matches!(cmd.paint, Paint::Button(_))
                    && cmd.rect.contains(p.x, p.y)
                {
                    let shape = crate::geometry::Contour::new(cmd.rect, cmd.radius, 2.);
                    if shape.sdf(p) <= 0. {
                        button = Some((cmd.node.clone(), cmd.path.clone()));
                    }
                }
            });
        }
        Some(Hit {
            blob: b.id.clone(),
            owner: b.owner.clone(),
            button,
        })
    }

    pub(super) fn feedback(&mut self) {
        let hovered = self
            .hover
            .as_ref()
            .filter(|_| self.hover_at.is_none() && self.drag.is_none());
        let pressed = self
            .pressed
            .as_ref()
            .filter(|p| p.clickable)
            .map(|p| &p.hit)
            .filter(|h| self.hover.as_ref() == Some(*h));
        let button = |h: &Hit| {
            h.button
                .as_ref()
                .map(|(node, _)| (h.blob.clone(), node.clone()))
        };
        let hover_button = hovered.and_then(button);
        let pressed_button = pressed.and_then(button);
        self.content.feedback(
            hover_button.as_ref().map(|(b, n)| (b, n)),
            pressed_button.as_ref().map(|(b, n)| (b, n)),
            self.reduced,
        );
        for b in self
            .bodies
            .iter_mut()
            .filter(|b| b.presence != Presence::Retiring)
        {
            let hover = hovered.is_some_and(|h| h.blob == b.id);
            let down = pressed.is_some_and(|h| h.blob == b.id && h.button.is_none());
            let dragging = self
                .drag
                .as_ref()
                .is_some_and(|d| b.id == BlobId::Anchor(Anchor::Detached(d.id.clone())));
            b.micro = if down { Preset::PRESS } else { Preset::MICRO };
            b.scale.target = if self.reduced || b.in_expansion {
                1.
            } else if dragging {
                1.04
            } else if down {
                if b.id == BlobId::Anchor(Anchor::Minimal) {
                    0.92
                } else {
                    0.96
                }
            } else if hover {
                if b.id == BlobId::Anchor(Anchor::Minimal) {
                    1.08
                } else if b.owner.is_none() {
                    1.04
                } else {
                    1.025
                }
            } else {
                1.
            };
            b.outline.target = if !b.in_expansion && (hover || down && self.reduced) {
                1.
            } else {
                0.
            };
            if self.reduced {
                b.scale.snap(1.);
                b.scale_x.snap(1.);
                b.nudge.snap(0.);
            }
        }
    }

    pub(super) fn within_expanded(&self, p: Point) -> bool {
        self.bodies
            .iter()
            .find(|b| matches!(b.id, BlobId::Expanded(_)) && b.presence == Presence::Live)
            .is_some_and(|b| {
                let inside = |body: &Body| {
                    body.contour(self.reduced)
                        .rect()
                        .outset(LEAVE_MARGIN)
                        .contains(p.x, p.y)
                };
                inside(b)
                    || matches!(&b.id, BlobId::Expanded(a)
                    if self.body(&BlobId::Anchor(a.clone())).is_some_and(inside))
            })
    }

    pub(super) fn track_pointer(&mut self) {
        let Some(p) = self.cursor else {
            return;
        };
        let hit = self.hit_test(p);
        if let Some(press) = &mut self.pressed
            && Some(&press.hit) != hit.as_ref()
        {
            press.clickable = false;
        }
        let within = self.within_expanded(p);
        let dock_expansion = self.bodies.iter().any(|b| {
            matches!(b.id, BlobId::Expanded(Anchor::Primary | Anchor::Minimal))
                && b.presence == Presence::Live
        });
        self.arbiter.dock_hover(
            hit.as_ref().is_some_and(|h| h.blob.dock()) || dock_expansion && within,
            self.now,
        );
        self.arbiter.banner_hover(
            hit.as_ref().is_some_and(|h| {
                matches!(h.blob, BlobId::Expanded(_)) && h.owner == self.arbiter.decision().expanded
            }),
            self.now,
        );
        if matches!(self.arbiter.decision().expanded, Some(Owner::Activity(_))) {
            if within {
                self.entered_expanded = true;
                self.collapse_at = None;
            } else if self.entered_expanded {
                self.collapse_at
                    .get_or_insert(self.now.saturating_add(COLLAPSE_DELAY));
            }
        }
        if hit != self.hover {
            // Keep the entry deadline while crossing Buttons in the same expanded body.
            self.hover_at = hit.as_ref().and_then(|h| {
                if matches!(h.blob, BlobId::Expanded(_))
                    && self.hover.as_ref().is_some_and(|old| old.blob == h.blob)
                {
                    self.hover_at
                } else {
                    Some(self.now.saturating_add(HOVER_DELAY))
                }
            });
            self.hover = hit;
            self.feedback();
        }
    }

    pub(super) fn leave(&mut self) {
        self.cursor = None;
        self.hover = None;
        self.hover_at = None;
        if let Some(press) = &mut self.pressed {
            press.clickable = false;
        }
        self.arbiter.dock_hover(false, self.now);
        self.arbiter.banner_hover(false, self.now);
        if self.entered_expanded
            && matches!(self.arbiter.decision().expanded, Some(Owner::Activity(_)))
        {
            self.collapse_at
                .get_or_insert(self.now.saturating_add(COLLAPSE_DELAY));
        }
        self.feedback();
    }

    pub(super) fn pointer_move(&mut self, p: Point) {
        self.cursor = Some(p);
        if let Some(d) = &self.drag {
            let id = d.id.clone();
            let center = Point::new(p.x - d.grab.x, p.y - d.grab.y);
            if let Some(park) = self.parks.get_mut(&id) {
                park.center = center;
            }
            if let Some(b) = self.body_mut(&BlobId::Anchor(Anchor::Detached(id))) {
                b.geom.x.target = center.x;
                b.geom.y.target = center.y;
            }
        } else if self
            .pressed
            .as_ref()
            .is_some_and(|press| press.origin.distance(p) >= 4.)
        {
            self.lift(p);
        }
        self.track_pointer();
        self.feedback();
    }

    fn lift(&mut self, p: Point) {
        let Some(press) = self.pressed.as_ref() else {
            return;
        };
        let Some(Owner::Activity(id)) = &press.hit.owner else {
            return;
        };
        let Some(body) = self.body(&press.hit.blob) else {
            return;
        };
        if body.in_expansion
            || press.hit.button.is_some()
            || !matches!(press.hit.blob, BlobId::Anchor(_))
            || body.owner != Some(Owner::Activity(id.clone()))
            || body.presence != Presence::Live
        {
            return;
        }
        let geom = body.geom;
        let scale = body.scale;
        let id = id.clone();
        let press = self.pressed.take().expect("the drag has an eligible press");
        let minimal = press.hit.blob == BlobId::Anchor(Anchor::Minimal);
        let primary_width = self
            .body(&BlobId::Anchor(Anchor::Primary))
            .map_or(0., |b| b.geom.width.target);
        let new = BlobId::Anchor(Anchor::Detached(id.clone()));
        if new != press.hit.blob {
            let mut lifted = Body::new(new.clone(), geom, 1.);
            lifted.owner = Some(Owner::Activity(id.clone()));
            lifted.scale = scale;
            self.bodies.retain(|b| b.id != new);
            self.bodies.push(lifted);
            if minimal && let Some(b) = self.body_mut(&press.hit.blob) {
                b.opacity.snap(0.);
            }
        }
        self.order += 1;
        let center = Point::new(p.x - press.grab.x, p.y - press.grab.y);
        self.parks.insert(
            id.clone(),
            Park {
                center,
                size: Size::new(geom.width.value, geom.height.value),
                reservation: self.order,
                requested: None,
                flight: Flight::Drag,
                order: self.order,
            },
        );
        self.arbiter.set_detached(&id, true, self.now);
        self.drag = Some(Drag {
            id,
            grab: press.grab,
            minimal,
            primary_width,
        });
        self.sync(false);
    }

    pub(super) fn release(&mut self, click: bool) {
        if let Some(d) = self.drag.take() {
            let id = d.id;
            let Some(b) = self.body(&BlobId::Anchor(Anchor::Detached(id.clone()))) else {
                return;
            };
            let center = b.geom.center();
            let fuse = b.connected() || self.viewport.dock_zone().contains(center.x, center.y);
            let size = self
                .layout(
                    &Owner::Activity(id.clone()),
                    Form::Compact(false),
                    LayoutPeer::None,
                )
                .size;
            let others: Vec<_> = self
                .parks
                .iter()
                .filter(|(other, _)| **other != id)
                .map(|(_, p)| Rect::around(p.center, p.size))
                .collect();
            let landing = (!fuse)
                .then(|| clamp_placement(self.viewport, center, size, &others))
                .flatten();
            if let Some(center) = landing {
                self.order += 1;
                self.parks.insert(
                    id.clone(),
                    Park {
                        reservation: self.order,
                        requested: Some((self.viewport, self.viewport.placement(center))),
                        flight: Flight::Release,
                        order: self.order,
                        center,
                        size,
                    },
                );
                let placement = self.viewport.placement(center);
                self.placements.insert(id.clone(), placement);
                self.events.push(StageEvent::Placement(id, Some(placement)));
            } else {
                self.parks.remove(&id);
                self.placements.remove(&id);
                self.arbiter.set_detached(&id, false, self.now);
                self.events.push(StageEvent::Placement(id, None));
            }
            self.sync(false);
            return;
        }
        let press = self.pressed.take();
        if let Some(press) = press
            && click
            && press.clickable
            && let Some(hit) = self.cursor.and_then(|p| self.hit_test(p))
            && hit == press.hit
        {
            if let (Some(owner), Some((node, path))) = (&hit.owner, hit.button) {
                self.events.push(StageEvent::Click {
                    owner: owner.clone(),
                    node,
                    path,
                });
                if let Owner::Alert(id) = owner {
                    self.arbiter.finish(id, AlertEndReason::User, self.now);
                }
            } else {
                match press.hit.blob {
                    BlobId::Anchor(Anchor::Primary) => {
                        let idle = self.arbiter.decision().primary.is_none();
                        self.arbiter.click_primary(self.now);
                        if idle
                            && self.arbiter.decision().primary.is_none()
                            && !self.reduced
                            && let Some(b) = self.body_mut(&BlobId::Anchor(Anchor::Primary))
                        {
                            b.scale_x.target = 1.05;
                        }
                    }
                    BlobId::Anchor(_) if let Some(Owner::Activity(id)) = &press.hit.owner => {
                        self.arbiter.click_activity(id, self.now)
                    }
                    _ => {}
                }
            }
            self.sync(false);
        } else {
            self.feedback();
        }
    }
}
