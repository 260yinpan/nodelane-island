use crate::native::{Display, Window};
use island_core::{
    geometry::{Contour, Point},
    scene::{Cluster, Frame, MAX_CLUSTER_BLOBS},
    view::Rect,
};
use std::mem::ManuallyDrop;
use windows::{
    Win32::{Foundation::RECT, Graphics::Gdi::*},
    core::{Error, Result},
};

struct Region(HRGN);
impl Region {
    fn new(rect: RECT) -> Result<Self> {
        // SAFETY: GDI copies the rectangle coordinates into a newly owned region.
        let r = unsafe { CreateRectRgnIndirect(&rect) };
        if r.is_invalid() {
            Err(Error::from_thread())
        } else {
            Ok(Self(r))
        }
    }
    fn union(&self, other: &Self) -> Result<()> {
        // SAFETY: Both HRGNs are live. CombineRgn permits the destination as an operand.
        if unsafe { CombineRgn(Some(self.0), Some(self.0), Some(other.0), RGN_OR) } == RGN_ERROR {
            Err(Error::from_thread())
        } else {
            Ok(())
        }
    }
}
impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: This HRGN has not been transferred to USER32.
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Footprint {
    Exact(Contour),
    Moving(RECT),
}

#[derive(Default, PartialEq)]
struct Shape {
    members: [Option<Footprint>; MAX_CLUSTER_BLOBS],
    interactive: u8,
    links: [Option<(u8, u8, f32)>; MAX_CLUSTER_BLOBS - 1],
}

fn client_rect(d: Display, r: Rect) -> RECT {
    let (x, y) = (d.rect.left - d.work.left, d.rect.top - d.work.top);
    RECT {
        left: x + (r.x * d.scale).floor() as i32,
        top: y + (r.y * d.scale).floor() as i32,
        right: x + (r.right() * d.scale).ceil() as i32,
        bottom: y + (r.bottom() * d.scale).ceil() as i32,
    }
}

impl Shape {
    fn from_cluster(d: Display, f: &Frame, c: &Cluster) -> Self {
        let mut s = Self::default();
        for (slot, &i) in c.blobs().iter().enumerate() {
            let b = &f.blobs[i];
            if b.interactive {
                s.interactive |= 1 << slot;
            }
            s.members[slot] = Some(if c.settled {
                Footprint::Exact(b.contour)
            } else {
                Footprint::Moving(client_rect(d, b.contour.rect()))
            });
        }
        for (slot, e) in c.folds().enumerate() {
            s.links[slot] = Some((e.a, e.b, e.k));
        }
        s
    }

    fn build(
        &self,
        d: Display,
        rows: &mut Vec<RECT>,
        frame: &Frame,
        cluster: &Cluster,
    ) -> Result<Region> {
        if self.interactive == 0 {
            return Region::new(RECT::default());
        }
        if let Some(Footprint::Moving(rect)) = self.members[0]
            && self.members[1..].iter().all(Option::is_none)
        {
            return Region::new(rect);
        }
        let total = Region::new(RECT::default())?;
        let mut bounds = [RECT::default(); MAX_CLUSTER_BLOBS];
        for (i, shape) in self.members.iter().flatten().enumerate() {
            bounds[i] = match shape {
                Footprint::Moving(r) => *r,
                Footprint::Exact(c) => client_rect(d, c.rect()),
            };
            if self.interactive & (1 << i) == 0 {
                continue;
            }
            let part = match shape {
                Footprint::Moving(r) => Region::new(*r)?,
                Footprint::Exact(c) => {
                    contour_rows(d, *c, rows);
                    scan_region(rows)?
                }
            };
            total.union(&part)?;
        }
        // A fold adds interior only where both previous fields are within k of
        // their contour. Bound that patch, then use the same component SDF as Stage.
        for &(a, b, k) in self.links.iter().flatten() {
            let (a, b) = (usize::from(a), usize::from(b));
            let (x, y) = (bounds[a], bounds[b]);
            let pad = (k * d.scale).ceil() as i32;
            let patch = RECT {
                left: x.left.max(y.left) - pad,
                right: x.right.min(y.right) + pad,
                top: x.top.max(y.top) - pad,
                bottom: x.bottom.min(y.bottom) + pad,
            };
            let growth = (k * d.scale * 0.25).ceil() as i32;
            bounds[b] = RECT {
                left: x.left.min(y.left) - growth,
                top: x.top.min(y.top) - growth,
                right: x.right.max(y.right) + growth,
                bottom: x.bottom.max(y.bottom) + growth,
            };
            if k == 0. || patch.left >= patch.right || patch.top >= patch.bottom {
                continue;
            }
            if !cluster.settled {
                total.union(&Region::new(patch)?)?;
                continue;
            }
            scan_patch(rows, patch, |x, y| {
                let p = Point::new(
                    ((x + d.work.left - d.rect.left) as f32 + 0.5) / d.scale,
                    ((y + d.work.top - d.rect.top) as f32 + 0.5) / d.scale,
                );
                cluster.hit(&frame.blobs, p).is_some()
            });
            total.union(&scan_region(rows)?)?;
        }
        Ok(total)
    }
}

fn contour_rows(d: Display, c: Contour, rows: &mut Vec<RECT>) {
    rows.clear();
    let bounds = client_rect(d, c.rect());
    for y in bounds.top..bounds.bottom {
        let py = (d.work.top - d.rect.top + y) as f32 + 0.5;
        let b = c.blob;
        let edge = ((py / d.scale - c.center.y).abs() - (b.height * 0.5 - b.radius)).max(0.);
        if edge > b.radius {
            continue;
        }
        let arc = if edge == 0. {
            b.radius
        } else {
            b.radius
                * (1. - (edge / b.radius).powf(b.exponent))
                    .max(0.)
                    .powf(1. / b.exponent)
        };
        let half = b.width * 0.5 - b.radius + arc;
        let origin = d.rect.left - d.work.left;
        let left = origin + ((c.center.x - half) * d.scale - 0.5).ceil() as i32;
        let right = origin + ((c.center.x + half) * d.scale - 0.5).floor() as i32 + 1;
        push_row(rows, left, right, y);
    }
}
// Each scanline is a complete GDI band. A bridge can split into multiple runs.
fn scan_patch(rows: &mut Vec<RECT>, area: RECT, mut contains: impl FnMut(i32, i32) -> bool) {
    rows.clear();
    for y in area.top..area.bottom {
        let mut x = area.left;
        while x < area.right {
            if !contains(x, y) {
                x += 1;
                continue;
            }
            let left = x;
            x += 1;
            while x < area.right && contains(x, y) {
                x += 1;
            }
            rows.push(RECT {
                left,
                right: x,
                top: y,
                bottom: y + 1,
            });
        }
    }
}
fn push_row(rows: &mut Vec<RECT>, left: i32, right: i32, y: i32) {
    if left >= right {
        return;
    }
    if let Some(r) = rows.last_mut()
        && r.left == left
        && r.right == right
        && r.bottom == y
    {
        r.bottom += 1;
    } else {
        rows.push(RECT {
            left,
            right,
            top: y,
            bottom: y + 1,
        });
    }
}

fn scan_region(rows: &[RECT]) -> Result<Region> {
    // Rectangles are full runs, generally only the cap rows differ. Build the
    // complete scanline data with one GDI call using reusable aligned storage.
    thread_local! {static DATA:std::cell::RefCell<Vec<RECT>>=const {std::cell::RefCell::new(Vec::new())};}
    if rows.is_empty() {
        return Region::new(RECT::default());
    }
    DATA.with_borrow_mut(|data| {
        const HEADER: usize = size_of::<RGNDATAHEADER>() / size_of::<RECT>();
        const {
            assert!(
                HEADER * size_of::<RECT>() == size_of::<RGNDATAHEADER>()
                    && align_of::<RECT>() >= align_of::<RGNDATAHEADER>()
            )
        };
        data.clear();
        data.resize(HEADER, RECT::default());
        data.extend_from_slice(rows);
        let mut bounds = rows[0];
        for r in &rows[1..] {
            bounds.left = bounds.left.min(r.left);
            bounds.right = bounds.right.max(r.right);
            bounds.bottom = bounds.bottom.max(r.bottom);
        }
        // SAFETY: Header and sorted non-overlapping scanline runs are contiguous
        // and aligned. ExtCreateRegion copies the data before this borrow ends.
        unsafe {
            data.as_mut_ptr()
                .cast::<RGNDATAHEADER>()
                .write(RGNDATAHEADER {
                    dwSize: size_of::<RGNDATAHEADER>() as u32,
                    iType: RDH_RECTANGLES,
                    nCount: rows.len() as u32,
                    nRgnSize: size_of_val(rows) as u32,
                    rcBound: bounds,
                });
            let r = ExtCreateRegion(
                None,
                size_of_val(data.as_slice()) as u32,
                data.as_ptr().cast(),
            );
            if r.is_invalid() {
                Err(Error::from_thread())
            } else {
                Ok(Region(r))
            }
        }
    })
}

#[derive(Default)]
pub(crate) struct InputRegion {
    parts: Vec<(Shape, Region)>,
    rows: Vec<RECT>,
    installed: bool,
    menu: Option<Contour>,
    menu_rows: Vec<RECT>,
}

impl InputRegion {
    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    pub fn update(&mut self, window: &Window, d: Display, frame: &Frame) -> Result<bool> {
        self.update_with_menu(window, d, frame, None)
    }

    pub fn update_with_menu(
        &mut self,
        window: &Window,
        d: Display,
        frame: &Frame,
        menu: Option<Contour>,
    ) -> Result<bool> {
        let mut changed = !self.installed || self.parts.len() != frame.clusters.len();
        if self.menu != menu {
            if let Some(contour) = menu {
                contour_rows(d, contour, &mut self.rows);
            } else {
                self.rows.clear();
            }
            // Many spring samples have the same physical hit region near rest.
            if self.menu_rows != self.rows {
                std::mem::swap(&mut self.menu_rows, &mut self.rows);
                changed = true;
            }
            self.menu = menu;
        }
        self.parts.truncate(frame.clusters.len());
        for (i, c) in frame.clusters.iter().enumerate() {
            let s = Shape::from_cluster(d, frame, c);
            if self.parts.get(i).is_some_and(|(old, _)| *old == s) {
                continue;
            }
            changed = true;
            let r = s.build(d, &mut self.rows, frame, c)?;
            if i == self.parts.len() {
                self.parts.push((s, r));
            } else {
                self.parts[i] = (s, r);
            }
        }
        if !changed {
            return Ok(false);
        }
        self.installed = false;
        let region = Region::new(RECT::default())?;
        for (_, part) in &self.parts {
            region.union(part)?;
        }
        if !self.menu_rows.is_empty() {
            region.union(&scan_region(&self.menu_rows)?)?;
        }
        // SAFETY: USER32 takes ownership of this unique HRGN only on success.
        if unsafe { SetWindowRgn(window.0, Some(region.0), false) } == 0 {
            return Err(Error::from_thread());
        }
        let _transferred = ManuallyDrop::new(region);
        self.installed = true;
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nonconvex_bridge_scanlines_are_disjoint_horizontal_bands() -> Result<()> {
        let area = RECT {
            left: 0,
            top: 0,
            right: 5,
            bottom: 3,
        };
        let contains = |x: i32, y: i32| match y {
            0 => x < 2,
            1 => x != 2,
            _ => x >= 3,
        };
        let mut rows = Vec::new();
        scan_patch(&mut rows, area, contains);
        assert_eq!(
            rows.iter()
                .map(|r| (r.left, r.right, r.top, r.bottom))
                .collect::<Vec<_>>(),
            [(0, 2, 0, 1), (0, 2, 1, 2), (3, 5, 1, 2), (3, 5, 2, 3)]
        );
        let region = scan_region(&rows)?;
        for y in 0..3 {
            for x in 0..5 {
                // SAFETY: The test owns the live HRGN and queries its client pixel coordinates.
                assert_eq!(
                    unsafe { PtInRegion(region.0, x, y) }.as_bool(),
                    contains(x, y)
                );
            }
        }
        Ok(())
    }
}
