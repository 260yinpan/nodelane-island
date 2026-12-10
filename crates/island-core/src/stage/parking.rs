use super::*;

impl<M: TextMeasurer> Stage<M> {
    /// Reserve resting footprints for flights as well as parked Blobs, so simultaneous
    /// restores of colliding Placements cannot settle on top of one another.
    pub(super) fn update_parking(&mut self, changed_ranks: &[PreviousRank]) {
        let removed: Vec<_> = self
            .parks
            .keys()
            .filter(|id| !self.arbiter.enabled(id))
            .cloned()
            .collect();
        for id in removed {
            self.parks.remove(&id);
            self.arbiter.park(&id, false);
        }
        if self
            .drag
            .as_ref()
            .is_some_and(|d| !self.parks.contains_key(&d.id))
        {
            self.drag = None;
        }
        let mut saved: Vec<_> = self
            .placements
            .keys()
            .filter(|id| self.arbiter.enabled(id))
            .cloned()
            .collect();
        saved.sort_by_key(|id| self.parks.get(id).map_or(u64::MAX, |p| p.reservation));
        let mut resting = Vec::new();
        let mut changed = Vec::new();
        for id in saved {
            if self.drag.as_ref().is_some_and(|d| d.id == id) {
                continue;
            }
            let size = self
                .layout(
                    &Owner::Activity(id.clone()),
                    Form::Compact(false),
                    LayoutPeer::None,
                )
                .size;
            let request = (self.viewport, self.placements[&id]);
            if let Some(park) = self.parks.get(&id)
                && park.requested == Some(request)
                && park.size == size
            {
                resting.push(Rect::around(park.center, size));
            } else {
                changed.push((id, request, size));
            }
        }
        for (id, request, size) in changed {
            let wanted = self.viewport.restore(request.1);
            if let Some(center) = clamp_placement(self.viewport, wanted, size, &resting) {
                resting.push(Rect::around(center, size));
                if let Some(park) = self.parks.get_mut(&id) {
                    if park.flight == Flight::Parked && park.center != center {
                        park.flight = Flight::Release;
                    }
                    park.center = center;
                    park.size = size;
                    park.requested = Some(request);
                } else {
                    self.order += 1;
                    self.parks.insert(
                        id.clone(),
                        Park {
                            reservation: self.order,
                            requested: Some(request),
                            flight: Flight::Queued,
                            order: self.order,
                            center,
                            size,
                        },
                    );
                }
                self.arbiter.park(&id, true);
            } else {
                self.parks.remove(&id);
                self.arbiter.park(&id, false);
            }
        }
        self.start_restores();
        self.arbiter.publish(changed_ranks, self.now);
    }
    fn start_restores(&mut self) -> bool {
        if !self.parks.values().any(|p| p.flight == Flight::Queued) {
            return false;
        }
        // Two Dock slots, one drag and one expansion leave four flight slots.
        // A returning fill and a retracting bridge still occupy their old slot.
        let restoring = self
            .parks
            .values()
            .filter(|p| p.flight == Flight::Restoring)
            .count();
        let lingering = self
            .bodies
            .iter()
            .filter(|b| {
                let BlobId::Anchor(Anchor::Detached(id)) = &b.id else {
                    return false;
                };
                !self
                    .parks
                    .get(id)
                    .is_some_and(|p| matches!(p.flight, Flight::Drag | Flight::Restoring))
                    && (b.coupled_to_dock()
                        || b.dock_motion == DockMotion::Flying && b.presence == Presence::Retiring)
            })
            .count();
        let mut started = false;
        for _ in restoring + lingering..4 {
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
        {
            let lifted = BlobId::Anchor(Anchor::Detached(d.id.clone()));
            if let Some(b) = self.bodies.iter().find(|b| b.id == lifted) {
                let g = self
                    .bodies
                    .iter()
                    .filter(|b| b.id.dock() && b.presence == Presence::Live)
                    .map(|dock| contour_gap(b.contour(self.reduced), dock.contour(self.reduced)))
                    .fold(f32::INFINITY, f32::min);
                if g >= 16. {
                    d.minimal = false;
                    changed = true;
                }
            }
        }
        for (id, p) in &mut self.parks {
            if matches!(p.flight, Flight::Restoring | Flight::Release)
                && self.bodies.iter().any(|b| {
                    matches!(&b.id,BlobId::Anchor(Anchor::Detached(k)) if k==id)
                        && b.presence != Presence::Retiring
                        && b.geom.settled()
                })
            {
                p.flight = Flight::Parked;
                self.order += 1;
                p.order = self.order;
                changed = true;
            }
        }
        if self.start_restores() || changed {
            self.sync(false);
        }
    }
}
