use super::{Action, install, views};
use island_core::{
    activity::{ActivityViews, ExpandedSize, ExpandedTier},
    layout::{self, CompactKind, Identity, Monospace, NodeId, Slot},
    view::*,
};
use mlua::{Function, Lua, Result, Table};
use std::path::Path;

fn vm() -> Result<Lua> {
    // SAFETY: These test chunks construct Views and call only the local test callbacks.
    let lua = unsafe { crate::trusted_vm() };
    lua.globals().set("ui", install(&lua, Path::new("."), 0)?)?;
    Ok(lua)
}

#[test]
fn all_slots_and_view_options_survive_snapshotting() -> Result<()> {
    let lua = vm()?;
    let (v, _) = views(
        lua.load(
            r##"
        local symbol = ui.symbol("", {size=17.5, color="#01020304"})
        local text = ui.text("123", {style="kpi", transition="numeric", lines=3, color="#ffe100"})
        local opts = {
            spacing=2.5, align="end", key="row", opacity=.75, frame={w=60,h=40},
            padding={x=1,y=2,left=3,bottom=4}, [7]=ui.spacer(3.5, {padding=2}), [2]=text,
        }
        local row = ui.hstack(opts)
        opts[2], opts.frame.w, opts.padding.x = symbol, 0, 0
        return {
            compact = {leading=symbol, trailing=ui.progress(.25, {color="#a0B1C2"})},
            minimal = ui.ring(.75),
            expanded = {
                size="l", leading=ui.vstack{align="start", symbol},
                trailing=ui.zstack{spacing=1, text},
                center=row,
                bottom=ui.button(symbol, function() end, {accent="#112233",padding={5,7,right=9}}),
            },
        }
    "##,
        )
        .eval()?,
    )?;
    let symbol = View::symbol_with("\u{e768}", Some(17.5), Some(Color::rgba(0x01020304)));
    assert_eq!(v.compact_leading, Some(symbol.clone()));
    assert_eq!(
        v.compact_trailing,
        Some(View::progress(0.25, Some(Color::rgb(0xa0b1c2))))
    );
    assert_eq!(v.minimal, Some(View::ring(0.75, None)));
    assert_eq!(v.expanded.size, ExpandedSize::L);
    assert_eq!(
        v.expanded.leading,
        Some(View::new(ViewKind::VStack(Stack {
            spacing: 0.,
            align: Align::Start,
            children: vec![symbol.clone()],
        })))
    );
    let text = View::new(ViewKind::Text(Text {
        content: "123".into(),
        style: TextStyle::Kpi,
        color: Some(Color::rgb(0xffe100)),
        lines: 3,
        transition: Some(ContentTransition::Numeric),
    }));
    assert_eq!(
        v.expanded.trailing,
        Some(View::new(ViewKind::ZStack(Stack {
            spacing: 1.,
            align: Align::Center,
            children: vec![text.clone()],
        })))
    );
    assert_eq!(
        v.expanded.center,
        Some(
            View::new(ViewKind::HStack(Stack {
                spacing: 2.5,
                align: Align::End,
                children: vec![text, View::spacer(3.5).padding(Insets::all(2.))],
            }))
            .key("row")
            .frame(Some(60.), Some(40.))
            .opacity(0.75)
            .padding(Insets {
                left: 3.,
                top: 2.,
                right: 1.,
                bottom: 4.,
            })
        )
    );
    assert_eq!(
        v.expanded.bottom,
        Some(
            View::accent_button(symbol, Color::rgb(0x112233)).padding(Insets {
                left: 5.,
                top: 7.,
                right: 9.,
                bottom: 7.,
            })
        )
    );
    assert_eq!(views(lua.create_table()?)?.0, ActivityViews::default());
    Ok(())
}

#[test]
fn canvas_records_local_geometry_immediately_and_releases_the_recorder() -> Result<()> {
    let lua = vm()?;
    let (v, _) = views(
        lua.load(
            r##"
        local points = {{x=-1, y=2}, {3, 4}, {5, 6, x=7}}
        local canvas = ui.canvas(20, 10, function(g)
            g:line(-1, 1, 2, 3, {color="#fF008080", width=1.5})
            g:rect(1, 2, 3, 4, {corner=2})
            g:path(points, {closed=true, width=.5})
            g:fill(points, {color="#abcdef"})
            saved = g
        end, {key="glyph", frame={h=6}, opacity=.5})
        points[1].x = 200
        assert(not pcall(function() saved:line(1, 2, 3, 4) end))
        return {minimal=canvas}
    "##,
        )
        .eval()?,
    )?;
    let points = [(-1., 2.), (3., 4.), (7., 6.)];
    assert_eq!(
        v.minimal,
        Some(
            View::canvas(
                20.,
                10.,
                [
                    CanvasOp::Line {
                        from: (-1., 1.),
                        to: (2., 3.),
                        width: 1.5,
                        color: Color::rgba(0xff008080)
                    },
                    CanvasOp::Rect {
                        rect: Rect::new(1., 2., 3., 4.),
                        corner: 2.,
                        color: Color::TEXT_PRIMARY
                    },
                    CanvasOp::Path {
                        points: points.into(),
                        width: 0.5,
                        closed: true,
                        fill: false,
                        color: Color::TEXT_PRIMARY
                    },
                    CanvasOp::Path {
                        points: points.into(),
                        width: 1.,
                        closed: true,
                        fill: true,
                        color: Color::rgb(0xabcdef)
                    },
                ]
            )
            .key("glyph")
            .frame(None, Some(6.))
            .opacity(0.5)
        )
    );
    Ok(())
}

#[test]
fn button_paths_and_explicit_keys_resolve_against_only_the_new_tree() -> Result<()> {
    let lua = vm()?;
    let page: Function = lua
        .load(
            r#"
        return function(updated)
            local function button(value, key)
                return ui.button(ui.text("x"), function() return value end, {key=key})
            end
            local label = updated and "new" or "old"
            local shared = button(label.." expanded", "shared")
            local outer = ui.button(button(label.." nested"), function() end, {key="container"})
            local a, b = shared, button("old action", "removed")
            if updated then a, b = button("other action", "other"), shared end
            local row = {a, b, outer}
            if updated then table.insert(row, 3, ui.hstack{button("wrong nested")}) end
            return {
                compact={leading=button(label.." compact", "shared")},
                expanded={leading=button(label.." unkeyed"),bottom=ui.hstack(row)},
            }
        end
    "#,
        )
        .eval()?;
    let (old, _) = views(page.call(false)?)?;
    let (_, buttons) = views(page.call(true)?)?;
    let compact = layout::compact(&old, 500., CompactKind::Single, None, &Monospace);
    let expanded = layout::expanded(&old, ExpandedTier::M, 500., &Monospace);
    let labels = |p: &layout::Primitive| -> Result<Option<String>> {
        buttons
            .get(&p.id, &p.path, Action::Button, false)
            .map(|f| f.call(()))
            .transpose()
    };
    assert_eq!(
        labels(compact.buttons().next().unwrap())?.as_deref(),
        Some("new compact")
    );
    let at = |slot, path: &[usize]| {
        expanded
            .buttons()
            .find(|p| p.path.slot == slot && &*p.path.children == path)
            .unwrap()
    };
    assert_eq!(
        labels(at(Slot::Leading, &[]))?.as_deref(),
        Some("new unkeyed")
    );
    assert_eq!(
        labels(at(Slot::Bottom, &[0]))?.as_deref(),
        Some("new expanded")
    );
    assert_eq!(labels(at(Slot::Bottom, &[1]))?, None);
    let nested = at(Slot::Bottom, &[2, 0]);
    assert!(matches!(nested.id, NodeId::Stable(Identity::Child(..))));
    assert_eq!(labels(nested)?.as_deref(), Some("new nested"));
    Ok(())
}

#[test]
fn late_path_clicks_respect_layouts_duplicate_keys_and_keyed_replacements() -> Result<()> {
    let lua = vm()?;
    let page: Function = lua
        .load(
            r#"
        return function(updated)
            local function button(key, label)
                return ui.button(ui.text("x"), function() return label end, {key=key})
            end
            return {
                compact={leading=ui.hstack{key="group",button("duplicate","hidden")},
                         trailing=button("duplicate","visible")},
                minimal=button("duplicate", "minimal"),
                expanded={
                    leading=ui.text("first", {key="duplicate"}),
                    center=button("duplicate", "duplicate in center"),
                    trailing=button(updated and "replacement" or nil, "trailing"),
                    bottom=ui.hstack{key="group",ui.text("moved")}
                },
            }
        end
    "#,
        )
        .eval()?;
    let (old, _) = views(page.call(false)?)?;
    let (_, callbacks) = views(page.call(true)?)?;
    let minimal = layout::minimal(&old, None, &Monospace);
    let expanded = layout::expanded(&old, ExpandedTier::M, 500., &Monospace);
    let button = minimal.buttons().next().unwrap();
    assert!(matches!(button.id, NodeId::Stable(Identity::Key(_))));
    let call = |p: &layout::Primitive| -> Result<Option<String>> {
        callbacks
            .get(&p.id, &p.path, Action::Button, false)
            .map(|f| f.call(()))
            .transpose()
    };
    assert_eq!(call(button)?.as_deref(), Some("minimal"));
    let anchor = layout::compact(&old, 500., CompactKind::Single, Some(&expanded), &Monospace);
    let visible = anchor.buttons().next().unwrap();
    assert_eq!(call(visible)?.as_deref(), Some("visible"));
    let (_, without_minimal) = views(
        lua.load(
            r#"{
        compact={leading=ui.button(ui.text("other"),function() end,{key="duplicate"})}
    }"#,
        )
        .eval()?,
    )?;
    assert!(
        without_minimal
            .get(&button.id, &button.path, Action::Button, false)
            .is_none()
    );
    let duplicate = expanded
        .buttons()
        .find(|p| p.path.slot == Slot::Center)
        .unwrap();
    assert!(matches!(duplicate.id, NodeId::Path(_)));
    assert_eq!(call(duplicate)?.as_deref(), Some("duplicate in center"));
    let replaced = expanded
        .buttons()
        .find(|p| p.path.slot == Slot::Trailing)
        .unwrap();
    assert!(matches!(replaced.id, NodeId::Path(_)));
    assert_eq!(call(replaced)?, None);
    Ok(())
}

#[test]
fn slider_and_toggle_actions_expire_when_the_same_key_becomes_read_only() -> Result<()> {
    let lua = vm()?;
    let page: Function = lua
        .load(
            r#"
        return function(mode, toggle)
            local opts = {key="level"}
            if mode == "width" then opts.frame = {w=0} end
            if mode == "height" then opts.frame = {h=0} end
            if mode == "padding" then opts.padding = {x=4} end
            local bar = toggle and ui.toggle(false, function() end, opts)
                or ui.slider(0.5, function() end, opts)
            if mode == "nested" then bar = ui.button(ui.hstack{bar}, function() end) end
            if mode == "hidden" then bar = ui.vstack{opacity=0, bar} end
            if mode == "parent" then bar = ui.vstack{frame={h=0}, ui.hstack{bar}} end
            if mode == "padding" then bar = ui.hstack{frame={w=8}, bar} end
            if mode == "hgap" then bar = ui.hstack{frame={w=8}, spacing=8, ui.symbol("Bell"), bar} end
            if mode == "vgap" then bar = ui.vstack{frame={h=8}, spacing=4, ui.spacer(), bar, ui.text("x")} end
            if mode == "empty" then bar = ui.hstack{frame={w=8}, spacing=8, ui.vstack{ui.spacer()}, bar} end
            if mode == "overlay" then bar = ui.zstack{frame={w=8}, spacing=8, ui.symbol("Bell"), bar} end
            if mode == "room" then bar = ui.hstack{frame={w=25}, spacing=8, ui.symbol("Bell"), bar} end
            if mode == "moved" then return {expanded={size="s", trailing=bar}} end
            return {compact={leading=bar}, minimal=bar,
                expanded={size=mode == "small" and "s" or "m", bottom=bar}}
        end
    "#,
        )
        .eval()?;
    for (toggle, action) in [(false, Action::Slider), (true, Action::Toggle(true))] {
        let (views_before, actions) = views(page.call(("visible", toggle))?)?;
        let layout = layout::expanded(&views_before, ExpandedTier::M, 500., &Monospace);
        let bar = &layout.primitives[0];
        assert!(actions.get(&bar.id, &bar.path, action, false).is_some());
        for slot in [Slot::CompactLeading, Slot::Minimal] {
            let mut path = bar.path.clone();
            path.slot = slot;
            assert!(actions.get(&bar.id, &path, action, false).is_none());
        }
        for mode in [
            "nested", "hidden", "small", "width", "height", "parent", "padding", "hgap", "vgap",
            "empty", "overlay", "room", "moved",
        ] {
            let (current, actions) = views(page.call((mode, toggle))?)?;
            let visible = matches!(mode, "empty" | "overlay" | "room" | "moved");
            let layout = layout::expanded(&current, current.expanded.size.into(), 500., &Monospace);
            assert_eq!(
                layout
                    .primitives
                    .iter()
                    .any(|p| p.id == bar.id && p.opacity > 0. && p.parent_button.is_none()),
                visible,
                "{mode}, toggle={toggle}"
            );
            assert_eq!(
                actions.get(&bar.id, &bar.path, action, false).is_some(),
                visible,
                "{mode}, toggle={toggle}"
            );
        }
    }
    Ok(())
}

#[test]
fn pager_limits_and_scope_are_checked_before_publication() -> Result<()> {
    let lua = vm()?;
    lua.load(
        r#"
        local pages = {}
        for i = 1, 8 do pages[i] = ui.text(tostring(i)) end
        full = ui.pager(pages)
        pages[9] = pages[1]
        assert(not pcall(ui.pager, pages))
        assert(not pcall(ui.pager, {}))
        assert(not pcall(ui.pager, {true}))
        assert(not pcall(ui.page_indicator, 0, 3))
        assert(not pcall(ui.page_indicator, 2, 1))
        assert(not pcall(ui.page_indicator, 1.5, 2))
        assert(not pcall(ui.page_indicator, 1.00000001, 2))
        assert(not pcall(ui.page_indicator, 2, 3.5))
        assert(not pcall(ui.page_indicator, 1, 9))
    "#,
    )
    .exec()?;
    for bad in [
        "{minimal=full}",
        "{compact={leading=full}}",
        "{expanded={size='s',bottom=full}}",
        "{expanded={center=ui.hstack{full}}}",
        "{expanded={center=full,bottom=full}}",
        "{expanded={center=ui.pager{full}}}",
        "{expanded={bottom=ui.pager{ui.text(''),ui.text('next')}}}",
    ] {
        assert!(views(lua.load(bad).eval()?).is_err(), "{bad}");
    }
    let (v, _) = views(lua.load(
        "{compact={leading=ui.text('top')},expanded={bottom=full,trailing=ui.page_indicator(1,1)}}"
    ).eval()?)?;
    assert!(super::validate_alert(&v).is_err());
    let layout = layout::expanded(&v, ExpandedTier::M, 500., &Monospace);
    assert_eq!(layout.primitives.len(), 9);
    assert_eq!(layout.primitives[7].page, Some(7));
    let (v, _) = views(
        lua.load("{expanded={trailing=ui.page_indicator(2,3)}}")
            .eval()?,
    )?;
    assert_eq!(v.expanded.trailing, Some(View::page_indicator(1, 3)));
    Ok(())
}

#[test]
fn malformed_views_and_canvas_errors_leave_the_next_evaluation_usable() -> Result<()> {
    let lua = vm()?;
    lua.load(
        r##"
        assert(not pcall(ui.text, "bad", {color="#+abcde"}))
        assert(not pcall(ui.symbol, "Timer", {size=1/0}))
        assert(not pcall(ui.symbol, "Timer", {size=-1, badge="#101010"}))
        assert(not pcall(ui.symbol, "Timer", {size=0}))
        assert(not pcall(ui.symbol, "Timre"))
        assert(not pcall(ui.text, "bad", {lines=1.5}))
        assert(not pcall(ui.text, "bad", {style="Label"}))
        assert(not pcall(ui.slider, 0/0, function() end))
        assert(not pcall(ui.slider, 0.5, nil))
        assert(not pcall(ui.toggle, 0, function() end))
        assert(not pcall(ui.toggle, "false", function() end))
        assert(not pcall(ui.toggle, nil, function() end))
        assert(not pcall(ui.toggle, false, nil))
        assert(not pcall(ui.toggle, true, function() end, {color="red"}))
        assert(not pcall(ui.hstack, {42}))
        assert(not pcall(ui.canvas, 1, 1, function(g) g:fill({{x=1}}) end))
        assert(not pcall(ui.canvas, 1, 1, function() error("draw failed") end))
    "##,
    )
    .exec()?;
    for bad in ["{minimal={}}", "{expanded={size='xl'}}"] {
        assert!(views(lua.load(bad).eval::<Table>()?).is_err());
    }
    assert_eq!(
        views(lua.load("{minimal=ui.text('ready')}").eval()?)?
            .0
            .minimal,
        Some(View::text("ready", TextStyle::Label))
    );
    Ok(())
}
