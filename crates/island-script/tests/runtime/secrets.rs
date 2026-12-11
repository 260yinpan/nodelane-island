use super::support::{Fixture, next};
use island_core::activity::HostCommand;
use island_script::{Credentials, PluginEvent, PluginHost, UnloadResult, discover};
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn a_secret_ref_resolves_offline_and_two_live_vms_only_access_their_own_slots() {
    let fixture = Fixture::new();
    let prefix = format!(
        "IslandTest-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    struct Cleanup(Vec<Credentials>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for store in &self.0 {
                for slot in store.list().unwrap() {
                    store.delete(&slot).unwrap();
                }
            }
        }
    }
    let cleanup = Cleanup(
        ["first", "second"]
            .map(|id| Credentials::with_prefix(&prefix, id).unwrap())
            .to_vec(),
    );
    let mut host = PluginHost::new(&fixture.dir.join("lib"))
        .unwrap()
        .with_credential_prefix(&prefix)
        .unwrap();
    for id in ["first", "second"] {
        fs::write(
            fixture.dir.join(format!("plugins/{id}.lua")),
            format!(
                r#"
--[[
==IslandPlugin==
@id {id}
@name {id}
@version 1
@api 1
==/IslandPlugin==
==Settings==
token = {{type="secret_ref", default="", label="令牌"}}
==/Settings==
]]
local s = island.secrets
assert(not s.has("token") and s.get("token") == nil and #s.list() == 0)
s.set("token", "{id}\0\255")
island.on("check", function()
  assert(s.has("token") and s.get("token") == "{id}\0\255" and s.list()[1] == "token")
  assert(s.delete("token") and not s.delete("token") and #s.list() == 0)
  island.activity {{id="deleted"}}
end)
island.activity {{id="stored"}}
"#
            ),
        )
        .unwrap();
    }
    let config = fixture.dir.join("config.toml");
    for spec in discover(&fixture.dir).unwrap().plugins {
        let id = spec.id.clone();
        assert_eq!(
            Credentials::setting_slot(&spec, "token").as_deref(),
            Some("token")
        );
        // SAFETY: Both scripts are the fixture above and use only their private CredMan prefix.
        unsafe { host.load(spec, None) }.unwrap();
        assert!(
            matches!(next(&host), HostCommand::Upsert(a) if a.id.plugin.as_ref() == id && a.id.id.as_ref() == "stored")
        );
    }
    for id in ["first", "second"] {
        host.send(
            id,
            PluginEvent::Custom {
                name: "check".into(),
                payload: None,
            },
        );
        assert!(
            matches!(next(&host), HostCommand::Upsert(a) if a.id.plugin.as_ref() == id && a.id.id.as_ref() == "deleted")
        );
    }
    for id in ["first", "second"] {
        assert_eq!(host.unload(id), UnloadResult::Exited);
    }
    assert!(cleanup.0.iter().all(|s| s.list().unwrap().is_empty()));
    assert!(!config.exists());
}
