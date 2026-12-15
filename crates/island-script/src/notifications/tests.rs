use super::*;

fn row(tag: &str, text: &str) -> Toast {
    Toast {
        source: "App".into(),
        group: "group".into(),
        tag: tag.into(),
        texts: vec![text.into()],
    }
}

const GENERIC: Id = (1, 0);
const EXACT: Id = (2, 0);

fn routed() -> Arc<Hub> {
    let hub = Arc::new(Hub::default());
    let watch = |key: &str, source: Option<&str>| Watch {
        generation: Weak::new(),
        key: key.into(),
        source: source.map(String::from),
        seen: None,
    };
    {
        // 用固定的合并信号代替后台线程，任何自动化测试都不读桌面通知。
        let mut r = hub.0.lock().unwrap();
        r.wake = Some(mpsc::sync_channel(1).0);
        r.watches.insert(GENERIC, watch("a", None));
        r.watches.insert(EXACT, watch("b", Some("App")));
    }
    hub.configure(
        [
            ("a".into(), BTreeSet::from(["App".into(), "Other".into()])),
            ("b".into(), BTreeSet::from(["App".into(), "Other".into()])),
        ]
        .into(),
    );
    hub
}

#[test]
fn routing_rebaseline_and_coalescing_follow_the_actual_consumer() {
    let hub = routed();
    let (generic, exact) = (GENERIC, EXACT);
    let read = |result| {
        hub.0
            .lock()
            .unwrap()
            .feeds
            .get_mut("App")
            .unwrap()
            .refresh(result)
    };
    let send = |rows| read(Ok(snapshot(rows)));
    assert!(send(vec![row("a", "history")]));
    let initial = hub.take(exact).unwrap();
    assert_eq!(initial.sources, [("App".into(), "ready")].into());
    assert!(initial.added.is_empty());
    let fallback = hub.take(generic).unwrap();
    assert_eq!(fallback.sources["App"], "standby");
    assert_eq!(fallback.sources["Other"], "starting");
    assert!(!send(vec![row("a", "history")]));
    assert!(send(vec![row("a", "first"), row("b", "gone")]));
    assert!(send(vec![row("a", "second")]));
    let added = hub.take(exact).unwrap();
    assert_eq!(added.added.len(), 1);
    assert_eq!(added.added[0].1.texts, ["second"]);
    assert!(hub.take(generic).is_none());
    let id = added.added[0].0.clone();
    send(vec![row("a", "third")]);
    assert_eq!(hub.take(exact).unwrap().updated[0].0, id);
    assert!(read(Err("denied")));
    let revoked = hub.take(exact).unwrap();
    assert_eq!(revoked.removed, [id]);
    assert_eq!(revoked.sources["App"], "denied");
    send(vec![row("a", "third")]);
    assert!(hub.take(exact).unwrap().added.is_empty());
    send(vec![row("a", "pending")]);
    hub.remove(2, None);
    assert!(hub.take(exact).is_none());
    send(vec![row("a", "pending")]);
    assert!(hub.take(generic).unwrap().added.is_empty());
    send(vec![row("", "same"), row("", "same")]);
    let pair = hub.take(generic).unwrap();
    assert_eq!(pair.added.len(), 2);
    send(vec![row("", "same")]);
    assert_eq!(hub.take(generic).unwrap().removed.len(), 1);
    hub.configure(Grants::new());
    let closed = hub.take(generic).unwrap();
    assert!(closed.sources.is_empty() && closed.removed.len() == 1);
    assert!(hub.0.lock().unwrap().feeds.is_empty());
}

#[test]
fn system_denial_discards_pending_content_across_sources_but_read_errors_are_local() {
    let hub = routed();
    hub.scan(|_| Ok(Items::new()));
    hub.scan(|s| match s {
        "App" => Ok(snapshot(vec![row("a", "visible")])),
        _ => Err("unavailable"),
    });
    let id = hub.take(EXACT).unwrap().added[0].0.clone();
    assert_eq!(hub.take(GENERIC).unwrap().sources["Other"], "unavailable");
    hub.scan(|s| match s {
        "App" => Ok(snapshot(vec![row("a", "pending")])),
        _ => Err("denied"),
    });
    let revoked = hub.take(EXACT).unwrap();
    assert!(revoked.updated.is_empty() && revoked.added.is_empty());
    assert_eq!(revoked.removed, [id]);
    assert_eq!(revoked.sources["App"], "denied");
    assert_eq!(hub.take(GENERIC).unwrap().sources["Other"], "denied");
    hub.scan(|_| Ok(snapshot(vec![row("a", "pending")])));
    assert!(hub.take(EXACT).unwrap().added.is_empty());
}

#[test]
fn unrelated_edits_keep_inflight_reads_but_revocation_stops_the_scan() {
    let hub = routed();
    hub.scan(|_| Ok(Items::new()));
    let mut grants = hub.0.lock().unwrap().grants.clone();
    grants.insert("unsubscribed".into(), BTreeSet::from(["App".into()]));
    hub.scan(|s| {
        if s == "App" {
            hub.configure(grants.clone());
            return Ok(snapshot(vec![row("a", "kept")]));
        }
        Ok(Items::new())
    });
    assert_eq!(hub.take(EXACT).unwrap().added.len(), 1);
    hub.scan(|s| {
        assert_eq!(s, "App");
        hub.configure(Grants::new());
        Ok(snapshot(vec![row("a", "late")]))
    });
    let closed = hub.take(EXACT).unwrap();
    assert!(closed.sources.is_empty() && closed.removed.len() == 1 && closed.updated.is_empty());
    assert!(!hub.scan(|_| unreachable!()));
    assert!(hub.0.lock().unwrap().wake.is_none());
}
