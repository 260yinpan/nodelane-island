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
    w.state.plugins[0]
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
    w.state.plugins[0].activities.push(activity("default"));
    assert!(w.has("default") && w.has("Dock 中"));
    w.state.plugins[0].activities.clear();
    let policy = &mut w.state.plugins[0].policy;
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
    w.state.plugins[0].policy.overrides.clear();
    w.state.plugins[0]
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
