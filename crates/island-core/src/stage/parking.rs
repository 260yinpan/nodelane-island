use super::*;

impl<M: TextMeasurer> Stage<M> {
    /// Reserve resting footprints for flights as well as parked Blobs, so simultaneous
    /// restores of colliding Placements cannot settle on top of one another.
    pub(super) fn update_parking(&mut self) {
        let removed: Vec<_> = self
            .parks
            .keys()
            .filter(|id| !self.arbiter.enabled(id))
            .cloned()
            .collect();
        for id in removed {
            self.parks.remove(&id);
            self.arbiter.set_detached(&id, false, self.now);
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
                    false,
                    None,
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
                self.arbiter.set_detached(&id, true, self.now);
            } else {
                self.parks.remove(&id);
                self.arbiter.set_detached(&id, false, self.now);
            }
        }
        self.start_restores();
    }
    fn start_restores(&mut self) {
        let ids: Vec<_> = self.arbiter.detached().map(|a| a.id.clone()).collect();
        let active = self
            .parks
            .iter()
            .filter(|(id, p)| p.flight == Flight::Restoring && ids.contains(id))
            .count();
        let mut queue: Vec<_> = self
            .parks
            .iter_mut()
            .filter(|(id, p)| p.flight == Flight::Queued && ids.contains(id))
            .map(|(_, p)| p)
            .collect();
        queue.sort_unstable_by_key(|p| p.reservation);
        for p in queue.into_iter().take(4usize.saturating_sub(active)) {
            p.flight = Flight::Restoring;
        }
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
        if changed {
            self.start_restores();
            self.sync(false);
        }
    }
}
