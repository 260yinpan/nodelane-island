use super::*;
use island_core::{activity::Presentation, prefs::window::Activity};

fn activity(channel: &str) -> Activity {
    Activity {
        id: "current".into(),
        channel: channel.into(),
        presentation: Some(Presentation::Compact),
        detached: false,
    }
}

#[test]
fn closed_channels_keep_their_placement_without_claiming_an_active_detached_blob() {
    let mut p = plugin("clock", 50);
    let mut a = activity("default");
    a.presentation = None;
    a.detached = true;
    p.activities.push(a);
    p.policy
        .overrides
        .entry("default".into())
        .or_default()
        .resident = Some(Residency::Off);
    let mut w = Window::new(1120., 900., vec![p]);
    let members = vec![ActivityId::new("clock", "current")];
    w.state.placements.push(DetachedGroup {
        members: members.clone(),
        placement: Placement::clamped(0.5, 0.5),
    });
    assert!(w.has("已记忆") && !w.has("已脱离"));
    w.choose("归位到 Dock");
    assert!(matches!(w.actions().as_slice(), [Command::Return(ids)] if *ids == members));
    w.choose("打扰与渠道");
    assert!(w.has("已关闭") && !w.has("已脱离"));
    w.choose("插件");
    assert!(!w.has("已脱离"));
    w.choose("运行与诊断");
    assert!(w.has("已关闭") && !w.has("归位到 Dock"));

    // 折叠或 Hidden 也可能没有 Presentation，不能据此否认仍活跃的 Detached Blob。
    w.plugins_mut()[0].policy.overrides.clear();
    assert!(w.has("1 个已脱离") && w.has("归位到 Dock"));
    w.choose("总览与停靠");
    assert!(w.has("已脱离") && !w.has("已记忆"));
}

#[test]
fn no_placement_does_not_imply_any_dock_occupancy() {
    let mut w = Window::new(880., 620., vec![]);
    assert!(w.has("停放位置") && !w.has("所有单元都在 Dock"));
}

#[test]
fn only_published_waiting_on_demand_activities_get_a_dock_hint() {
    let mut p = plugin("clock", 50);
    p.policy.channels.insert(
        "live".into(),
        ChannelPolicy::Activity {
            resident: Residency::OnDemand,
        },
    );
    let mut w = Window::new(1120., 820., vec![p]);
    w.state.environment.idle_visible = true;
    w.choose("打扰与渠道");
    assert!(w.has("未发布") && !w.has("待命") && !w.has("滚动切换"));
    let mut a = activity("live");
    a.presentation = None;
    w.plugins_mut()[0].activities.push(a);
    assert!(w.has("待命") && w.has("在 Dock 上滚动切换"));
    w.choose("插件");
    assert!(w.has("在 Dock 上滚动切换"));
    w.plugins_mut()[0].activities[0].presentation = Some(Presentation::Compact);
    assert!(w.has("Dock 中") && !w.has("滚动切换"));
    w.plugins_mut()[0].activities[0].detached = true;
    assert!(w.has("已脱离") && !w.has("滚动切换"));
}

#[test]
fn hidden_idle_hint_uses_the_registered_key_until_a_resident_returns_to_the_dock() {
    let mut p = plugin("clock", 50);
    p.policy
        .overrides
        .entry("default".into())
        .or_default()
        .resident = Some(Residency::OnDemand);
    p.activities.push(Activity {
        presentation: None,
        ..activity("default")
    });
    let mut other = plugin("other", 20);
    other.activities.push(Activity {
        detached: true,
        ..activity("default")
    });
    let mut w = Window::new(1120., 920., vec![p, other]);
    w.state.environment.idle_visible = false;
    w.state.environment.hotkey.binding = "Ctrl+Alt+T".parse().unwrap();
    w.state.environment.active_hotkey = Some("Ctrl+Alt+H".parse().unwrap());
    w.choose("打扰与渠道");
    assert!(w.has("Ctrl+Alt+H") && w.has("临时唤出首项") && !w.has("Ctrl+Alt+T"));
    w.state.environment.active_hotkey = None;
    assert!(w.has("启用空闲胶囊或改为常驻") && !w.has("Ctrl+Alt"));
    w.plugins_mut()[1].activities[0].detached = false;
    assert!(w.has("在 Dock 上滚动切换") && !w.has("启用空闲胶囊"));
    w.plugins_mut()[1]
        .policy
        .overrides
        .entry("default".into())
        .or_default()
        .resident = Some(Residency::Off);
    assert!(w.has("启用空闲胶囊或改为常驻"));
}

#[test]
fn extra_only_tables_have_no_reset_and_no_implicit_rows() {
    let mut p = plugin("bell", 1);
    p.policy
        .channels
        .insert("ring".into(), ChannelPolicy::DEFAULT_ALERT);
    for name in ["ring", "alert", "default"] {
        p.policy
            .overrides
            .insert(name.into(), ChannelOverride::default());
    }
    let mut w = Window::new(960., 800., vec![p]);
    w.choose("打扰与渠道");
    assert!(w.has("ring"));
    assert!(!w.has("↺") && !w.has("alert") && !w.has("default"));
    w.plugins_mut()[0]
        .policy
        .overrides
        .get_mut("ring")
        .unwrap()
        .enabled = Some(false);
    w.choose("↺");
    assert!(
        matches!(w.actions().as_slice(), [Command::Channel(id, ChannelEdit::Reset)]
        if *id == ChannelId::new("bell", "ring"))
    );
}

#[test]
fn implicit_channels_follow_actual_publication_menu_target_or_matching_override() {
    let mut p = plugin("mixed", 1);
    p.policy
        .channels
        .insert("ring".into(), ChannelPolicy::DEFAULT_ALERT);
    let mut w = Window::new(1120., 860., vec![p]);
    w.choose("打扰与渠道");
    assert!(!w.has("default"));
    w.plugins_mut()[0].activities.push(activity("default"));
    assert!(w.has("default") && w.has("Dock 中"));
    w.plugins_mut()[0].activities.clear();
    let policy = &mut w.plugins_mut()[0].policy;
    policy
        .overrides
        .entry("default".into())
        .or_default()
        .resident = Some(Residency::OnDemand);
    policy.overrides.entry("alert".into()).or_default().enabled = Some(false);
    assert!(w.has("alert") && w.has("default"));
    w.choose("常驻");
    assert!(
        matches!(w.actions().as_slice(), [Command::Channel(id, ChannelEdit::Resident(Residency::Always))]
        if *id == ChannelId::new("mixed", "default"))
    );
    w.plugins_mut()[0].policy.overrides.clear();
    w.plugins_mut()[0]
        .policy
        .channels
        .insert("ring".into(), ChannelPolicy::DEFAULT_ACTIVITY);
    let id = ChannelId::new("mixed", "alert");
    w.send(Input::Open(Target::Channel(id.clone())));
    assert!(w.has("alert") && !w.has("default"));
    w.actions();
    w.choose("试发");
    assert!(matches!(w.actions().as_slice(), [Command::TestAlert(channel)] if *channel == id));
}

#[test]
fn reverse_kind_declarations_own_their_names_even_when_a_fallback_is_targeted() {
    for (key, policy, absent) in [
        ("default", ChannelPolicy::DEFAULT_ALERT, "常驻"),
        ("alert", ChannelPolicy::DEFAULT_ACTIVITY, "试发"),
    ] {
        let mut p = plugin("reversed", 1);
        p.policy.channels.insert(key.into(), policy);
        let change = p.policy.overrides.entry(key.into()).or_default();
        if key == "default" {
            change.resident = Some(Residency::OnDemand);
            p.activities.push(activity("default"));
        } else {
            change.enabled = Some(false);
        }
        let mut w = Window::new(1120., 820., vec![p]);
        w.send(Input::Open(Target::Channel(ChannelId::new(
            "reversed", key,
        ))));
        assert!(w.has(key) && !w.has(absent) && !w.has("↺"));
    }
}
