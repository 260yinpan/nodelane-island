use super::*;

impl<M: TextMeasurer> Stage<M> {
    /// Live screen-space interaction frames in left-to-right order. The SDF stays on the Blob.
    pub fn segments(&self, blob: &BlobId) -> impl Iterator<Item = Segment<'_>> {
        self.body(blob)
            .into_iter()
            .flat_map(move |b| b.segments.iter().map(move |s| b.segment(s, self.reduced)))
    }

    /// A single moving hover surface per capsule. Its center and extent use the
    /// same spring weights as the redirected feedback, including on interruptions.
    pub fn segment_surfaces(&self, blob: &BlobId, mut draw: impl FnMut(Rect, f32)) {
        let mut alpha = 0.;
        let mut rect = Rect::default();
        for s in self
            .segments(blob)
            .filter(|s| s.surface_alpha > 0. && s.rect.width > 0.)
        {
            let r = crate::motion::scaled(s.rect, s.rect.midpoint(), s.scale);
            if self.reduced {
                draw(r, s.surface_alpha);
                continue;
            }
            alpha += s.surface_alpha;
            let weight = s.surface_alpha / alpha;
            rect.x += (r.x - rect.x) * weight;
            rect.y += (r.y - rect.y) * weight;
            rect.width += (r.width - rect.width) * weight;
            rect.height += (r.height - rect.height) * weight;
        }
        if alpha > 0. {
            draw(rect, alpha.min(f32::from(Color::SURFACE_PRESSED.a) / 255.));
        }
    }

    pub fn anchor_for(&self, id: &ActivityId) -> Option<Anchor> {
        self.parks
            .iter()
            .find(|(_, p)| p.members.contains(id))
            .map(|(&key, _)| Anchor::Detached(key))
            .or_else(|| {
                self.arbiter
                    .decision()
                    .dock
                    .contains(&Owner::Activity(id.clone()))
                    .then_some(Anchor::Dock)
            })
    }

    pub(super) fn owners(&self, a: Anchor) -> Vec<Owner> {
        match a {
            Anchor::Dock => self.arbiter.decision().dock.clone(),
            Anchor::Detached(id) => self
                .parks
                .get(&id)
                .into_iter()
                .flat_map(|p| p.members.iter().cloned().map(Owner::Activity))
                .collect(),
        }
    }

    fn segment_layout(&mut self, owner: &Owner, form: Form) -> Arc<Layout> {
        if let Form::Overflow(count) = form {
            return self.overflow_layout(count);
        }
        let peer = match owner {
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
        self.layout(owner, form, peer)
    }

    fn segment_plan(&mut self, owner: Owner, form: Form) -> SegmentPlan {
        SegmentPlan {
            layout: self.segment_layout(&owner, form),
            accent: self.accent(&owner),
            owner,
            form,
            rect: Rect::default(),
        }
    }

    fn change_form(&mut self, p: &mut SegmentPlan, form: Form) {
        p.layout = self.segment_layout(&p.owner, form);
        p.form = form;
    }

    fn focus_index(&self, anchor: Anchor, owners: &[Owner], expanded: Option<&Owner>) -> usize {
        let minimal = expanded.is_some_and(|owner| {
            self.segments(&BlobId::Anchor(anchor))
                .any(|s| s.owner == owner && s.kind == SegmentKind::Minimal)
        });
        let hover = self
            .density_hover
            .as_ref()
            .filter(|(blob, _)| *blob == BlobId::Anchor(anchor))
            .map(|(_, owner)| owner)
            .filter(|owner| !minimal || Some(*owner) != expanded);
        let demand = (anchor == Anchor::Dock)
            .then(|| self.arbiter.on_demand().last())
            .flatten();
        let focus = demand
            .or_else(|| self.focus.get(&anchor))
            .cloned()
            .map(Owner::Activity);
        hover
            .or(expanded.filter(|_| !minimal))
            .or(focus.as_ref())
            .and_then(|o| owners.iter().position(|v| v == o))
            .unwrap_or_else(|| {
                (0..owners.len())
                    .max_by_key(|&i| (self.arbiter.priority(&owners[i]), std::cmp::Reverse(i)))
                    .expect("nonempty capsule")
            })
    }

    /// Rects are local to the capsule center. Pure translation never relays out the ink.
    pub(super) fn capsule(
        &mut self,
        anchor: Anchor,
        mut owners: Vec<Owner>,
        expanded: Option<(&Owner, ExpandedTier)>,
    ) -> (Vec<SegmentPlan>, Size) {
        let budget = match anchor {
            Anchor::Dock => self.viewport.dock_limit(),
            Anchor::Detached(_) => self.viewport.detached_limit(),
        };
        match owners.len() {
            0 => return (Vec::new(), Size::new(96., 24.)),
            1 => {
                let form = if self
                    .drag
                    .as_ref()
                    .is_some_and(|d| anchor == Anchor::Detached(d.id) && d.minimal)
                {
                    Form::Minimal
                } else {
                    Form::compact(CompactKind::Single, budget)
                };
                let mut p = self.segment_plan(owners.pop().expect("one Segment"), form);
                if let Some((_, tier)) = expanded {
                    p.layout = self.layout(&p.owner, form, LayoutPeer::Omit(tier));
                }
                let size = p.layout.size;
                p.rect = Rect::around(Point::default(), size);
                return (vec![p], size);
            }
            _ => {}
        }
        let focus = self.focus_index(anchor, &owners, expanded.map(|(o, _)| o));
        let count = owners.len();
        let mut plans: Vec<_> = owners
            .into_iter()
            .enumerate()
            .map(|(i, o)| self.segment_plan(o, Form::segment(i == 0, i + 1 == count, budget)))
            .collect();
        let held = if self
            .density_hover
            .as_ref()
            .is_some_and(|(b, _)| *b == BlobId::Anchor(anchor))
        {
            self.hover_width.min(budget)
        } else {
            0.
        };
        self.fit_segments(&mut plans, focus, budget, held, expanded.map(|(o, _)| o));
        // Choose the density of the intact capsule first. Removing migrated ink
        // must not change which Presentations its siblings use.
        if let Some((owner, tier)) = expanded
            && let Some(p) = plans.iter_mut().find(|p| p.owner == *owner)
        {
            p.layout = self.layout(owner, p.form, LayoutPeer::Omit(tier));
            if p.form == Form::Minimal && !p.layout.has_elements() {
                let mut closed = (*p.layout).clone();
                closed.size.width = 0.;
                p.layout = Arc::new(closed);
            }
        }
        let natural = capsule_width(&plans);
        let slack = if expanded.is_none() {
            (held - natural).max(0.)
        } else {
            0.
        };
        let width = natural + slack;
        let mut x = 4. - width * 0.5;
        for p in &mut plans {
            let extra = if self
                .density_hover
                .as_ref()
                .is_some_and(|(b, o)| *b == BlobId::Anchor(anchor) && *o == p.owner)
            {
                slack
            } else {
                0.
            };
            p.rect = Rect::new(x, -13., p.layout.size.width + extra, 26.);
            x = p.rect.right() + 4.;
        }
        (plans, Size::new(width, 34.))
    }

    fn fit_segments(
        &mut self,
        plans: &mut Vec<SegmentPlan>,
        focus: usize,
        budget: f32,
        held: f32,
        expanded: Option<&Owner>,
    ) {
        let mut width = capsule_width(plans);
        if width <= budget {
            return;
        }
        let mut order: Vec<_> = (0..plans.len())
            .filter(|&i| i != focus && !matches!(plans[i].owner, Owner::Alert(_)))
            .collect();
        order.sort_unstable_by_key(|&i| {
            (self.arbiter.priority(&plans[i].owner), std::cmp::Reverse(i))
        });
        for &i in &order {
            let p = &mut plans[i];
            let saved = p.layout.size.width - 26.;
            if saved <= 0. {
                continue;
            }
            self.change_form(p, Form::Minimal);
            width -= saved;
            if width <= budget {
                break;
            }
        }
        if width > budget {
            self.fold_tail(plans, focus, width, budget, expanded);
        } else if held > width {
            // A wide neighbour may release enough space for another complete seat.
            let mut free = held - width;
            let n = plans.len();
            for &i in order.iter().rev() {
                let p = &mut plans[i];
                if p.form != Form::Minimal {
                    continue;
                }
                let form = Form::segment(i == 0, i + 1 == n, budget);
                let full = self.segment_layout(&p.owner, form);
                let extra = full.size.width - p.layout.size.width;
                if extra <= free {
                    p.form = form;
                    p.layout = full;
                    free -= extra;
                }
            }
        }
    }

    fn fold_tail(
        &mut self,
        plans: &mut Vec<SegmentPlan>,
        focus: usize,
        mut width: f32,
        budget: f32,
        expanded: Option<&Owner>,
    ) {
        let protected = plans[focus].owner.clone();
        let mut end = plans.len();
        let mut count = 0;
        let mut folded = None;
        while let Some(i) = plans[..end].iter().rposition(|p| {
            p.owner != protected
                && Some(&p.owner) != expanded
                && !matches!(p.owner, Owner::Alert(_))
        }) {
            let removed = plans.remove(i);
            width -= removed.layout.size.width + 4.;
            folded = Some(removed.owner);
            end = i;
            count += 1;
            // The first survivor touches the left end cap. The right end now belongs to +K.
            let last = plans.len() - 1;
            for i in [Some(0), (last != 0).then_some(last)].into_iter().flatten() {
                let p = &mut plans[i];
                let form = Form::segment(i == 0, false, budget);
                if matches!(p.form, Form::Compact(..)) && p.form != form {
                    width -= p.layout.size.width;
                    self.change_form(p, form);
                    width += p.layout.size.width;
                }
            }
            if width < budget && width + self.overflow_layout(count).size.width + 4. <= budget {
                break;
            }
        }
        let counter = folded.map(|owner| self.segment_plan(owner, Form::Overflow(count)));
        let extra = counter.as_ref().map_or(0., |p| p.layout.size.width + 4.);
        if width + extra > budget {
            let n = plans.len();
            let share = (budget - extra - 4. - 4. * n as f32) / n as f32;
            for (i, p) in plans.iter_mut().enumerate() {
                self.change_form(p, Form::segment(i == 0, i + 1 == n && count == 0, share));
            }
        }
        plans.extend(counter);
    }

    fn overflow_layout(&mut self, count: usize) -> Arc<Layout> {
        self.counters
            .entry(count)
            .or_insert_with(|| Arc::new(layout::overflow(count, &self.measurer)))
            .clone()
    }

    pub(super) fn update_density(&mut self) {
        let new = self
            .hover
            .as_ref()
            .filter(|h| {
                self.hover_at.is_none()
                    && self.drag.is_none()
                    && matches!(h.blob, BlobId::Anchor(_))
            })
            .and_then(|h| h.owner.as_ref().map(|o| (h.blob, o.clone())));
        if new != self.density_hover {
            self.hover_width = new
                .as_ref()
                .and_then(|(id, owner)| {
                    self.body(id).filter(|b| {
                        b.segments
                            .iter()
                            .any(|s| s.owner == *owner && s.kind == SegmentKind::Minimal)
                    })
                })
                .map_or(0., |b| b.geom.width.value);
            self.density_hover = new;
            if !self.placements.is_empty() {
                self.update_parking();
            }
            self.sync(None);
        }
    }

    pub(super) fn rotate(&mut self, anchor: Anchor, reverse: bool) {
        if self.arbiter.hidden()
            || self.arbiter.decision().expanded.is_some()
            || self.wheel_at.is_some_and(|at| self.now < at)
        {
            return;
        }
        let overflow = self
            .segments(&BlobId::Anchor(anchor))
            .any(|s| matches!(s.kind, SegmentKind::Overflow(_)));
        let before = self.arbiter.decision().dock.clone();
        if anchor == Anchor::Dock {
            self.arbiter.rotate(reverse, self.now);
        }
        self.density_hover = None;
        self.hover_width = 0.;
        if overflow && (anchor != Anchor::Dock || self.arbiter.on_demand().is_empty()) {
            let owners = self.owners(anchor);
            let ids: Vec<_> = owners
                .iter()
                .filter_map(|o| {
                    if let Owner::Activity(id) = o {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect();
            if !ids.is_empty() {
                let i = ids
                    .iter()
                    .position(|id| Some(*id) == self.focus.get(&anchor))
                    .unwrap_or(0);
                let i = if reverse {
                    (i + ids.len() - 1) % ids.len()
                } else {
                    (i + 1) % ids.len()
                };
                self.focus.insert(anchor, ids[i].clone());
            }
        } else if before == self.arbiter.decision().dock {
            return;
        }
        self.wheel_at = Some(self.now.saturating_add(Duration::from_millis(140)));
        if !self.reduced
            && let Some(b) = self.body_mut(&BlobId::Anchor(anchor))
        {
            b.nudge.target = if reverse { -6. } else { 6. };
        }
        if !self.placements.is_empty() {
            self.update_parking();
        }
        self.sync(Some(anchor));
    }
}

fn capsule_width(plans: &[SegmentPlan]) -> f32 {
    4. + plans.iter().map(|p| p.layout.size.width + 4.).sum::<f32>()
}

impl Form {
    pub(super) fn segment_kind(self) -> SegmentKind {
        match self {
            Self::Compact(..) => SegmentKind::Compact,
            Self::Minimal => SegmentKind::Minimal,
            Self::Overflow(n) => SegmentKind::Overflow(n),
            Self::Expanded(_) => unreachable!("only anchors have Segments"),
        }
    }
    fn segment(first: bool, last: bool, limit: f32) -> Self {
        Self::compact(CompactKind::Segment { first, last }, limit)
    }

    pub(super) fn compact(kind: CompactKind, limit: f32) -> Self {
        Self::Compact(kind, limit.to_bits())
    }
}
