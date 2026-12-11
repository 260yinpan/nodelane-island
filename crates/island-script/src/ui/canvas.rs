use super::{
    options::{Finite, Options, axis},
    tree::leaf,
};
use island_core::view::{Canvas, CanvasOp, Color, Rect, ViewKind};
use mlua::{AnyUserData, Error, Function, Lua, Result, Table, UserData, UserDataMethods};

#[derive(Default)]
struct Graphics(Vec<CanvasOp>);

impl UserData for Graphics {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut(
            "line",
            |_, g, (x1, y1, x2, y2, opts): (Finite, Finite, Finite, Finite, Options)| {
                g.0.push(CanvasOp::Line {
                    from: (x1.0, y1.0),
                    to: (x2.0, y2.0),
                    width: opts.number("width")?.unwrap_or(1.),
                    color: opts.color("color")?.unwrap_or(Color::TEXT_PRIMARY),
                });
                Ok(())
            },
        );
        methods.add_method_mut(
            "rect",
            |_, g, (x, y, w, h, opts): (Finite, Finite, Finite, Finite, Options)| {
                g.0.push(CanvasOp::Rect {
                    rect: Rect::new(x.0, y.0, w.0, h.0),
                    corner: opts.number("corner")?.unwrap_or_default(),
                    color: opts.color("color")?.unwrap_or(Color::TEXT_PRIMARY),
                });
                Ok(())
            },
        );
        for (name, fill) in [("path", false), ("fill", true)] {
            methods.add_method_mut(name, move |_, g, (points, opts): (Table, Options)| {
                let mut vertices = Vec::with_capacity(points.raw_len());
                for point in points.sequence_values::<Table>() {
                    let point = point?;
                    let x =
                        axis(&point, "x", 1)?.ok_or_else(|| Error::runtime("missing point x"))?;
                    let y =
                        axis(&point, "y", 2)?.ok_or_else(|| Error::runtime("missing point y"))?;
                    vertices.push((x, y));
                }
                g.0.push(CanvasOp::Path {
                    points: vertices.into(),
                    width: opts.number("width")?.unwrap_or(1.),
                    closed: fill || opts.get("closed")?.unwrap_or(false),
                    fill,
                    color: opts.color("color")?.unwrap_or(Color::TEXT_PRIMARY),
                });
                Ok(())
            });
        }
    }
}

pub(super) fn canvas(
    lua: &Lua,
    (w, h, draw, opts): (Finite, Finite, Function, Options),
) -> Result<AnyUserData> {
    let mut g = Graphics::default();
    lua.scope(|scope| draw.call::<()>(scope.create_userdata_ref_mut(&mut g)?))?;
    leaf(
        lua,
        &opts,
        ViewKind::Canvas(Canvas {
            width: w.0,
            height: h.0,
            ops: g.0.into(),
        }),
    )
}
