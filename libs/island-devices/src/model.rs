use std::collections::BTreeMap;
use windows::core::GUID;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    Paired,
    Render,
    Capture,
}

impl Source {
    pub const ALL: [Self; 3] = [Self::Paired, Self::Render, Self::Capture];
}

// More specific identities take precedence across a physical device's endpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    Bluetooth,
    Microphone,
    Speaker,
    Camera,
    Phone,
    Headphones,
}

impl Kind {
    pub fn classify(source: Source, name: &str, category: &str) -> Self {
        let label = format!("{category} {name}").to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| label.contains(word));
        if has(&[
            "headphone",
            "headset",
            "earphone",
            "earbud",
            "airpods",
            "buds",
            "耳机",
            "耳麦",
            "耳機",
            "耳麥",
        ]) {
            Self::Headphones
        } else if has(&["smartphone", "iphone", "手机", "手機"])
            || label
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word == "phone")
        {
            Self::Phone
        } else if has(&["camera", "webcam", "摄像", "攝像", "相机", "相機"]) {
            Self::Camera
        } else if source == Source::Render || has(&["speaker", "音箱", "扬声器", "揚聲器"])
        {
            Self::Speaker
        } else if source == Source::Capture || has(&["microphone", "麦克风", "麥克風"]) {
            Self::Microphone
        } else {
            Self::Bluetooth
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Headphones => "headphones",
            Self::Speaker => "speaker",
            Self::Microphone => "microphone",
            Self::Phone => "phone",
            Self::Camera => "camera",
            Self::Bluetooth => "bluetooth",
        }
    }
}

pub(crate) fn physical_id(container: Option<GUID>, endpoint_id: &str) -> String {
    // The base container identifies the computer, not a peripheral plugged into an audio jack.
    const BASE_CONTAINER: GUID = GUID::from_u128(0x00000000_0000_0000_ffff_ffffffffffff);
    match container.filter(|guid| *guid != GUID::zeroed() && *guid != BASE_CONTAINER) {
        Some(guid) => format!("{guid:?}"),
        None => endpoint_id.to_owned(),
    }
}

pub(crate) struct Endpoint {
    pub physical_id: String,
    pub name: String,
    pub kind: Kind,
    pub connected: bool,
    pub battery: Option<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Device {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub connected: bool,
    pub bluetooth: bool,
    pub battery: Option<u8>,
}

// Classic and LE endpoints can both publish charge for the same container.
struct Observation {
    endpoint: Endpoint,
    battery_revision: u64,
}

fn aggregate<'a>(
    id: &str,
    endpoints: impl Iterator<Item = (Source, &'a Observation)>,
) -> Option<Device> {
    let mut device = Device {
        id: id.to_owned(),
        name: String::new(),
        kind: Kind::Bluetooth,
        connected: false,
        bluetooth: false,
        battery: None,
    };
    let mut found = false;
    let mut battery_revision = 0;
    for (source, observation) in endpoints {
        let endpoint = &observation.endpoint;
        found = true;
        // Paired friendly names precede render/capture interface descriptions in the map.
        if device.name.is_empty() && !endpoint.name.trim().is_empty() {
            device.name.clone_from(&endpoint.name);
        }
        device.kind = device.kind.max(endpoint.kind);
        device.connected |= endpoint.connected;
        device.bluetooth |= source == Source::Paired;
        if endpoint.battery.is_some() && observation.battery_revision > battery_revision {
            battery_revision = observation.battery_revision;
            device.battery = endpoint.battery;
        }
    }
    if device.name.is_empty() {
        device.name = device.kind.as_str().to_owned();
    }
    found.then_some(device)
}

#[derive(Default)]
pub(crate) struct Inventory {
    endpoints: BTreeMap<(Source, String), Observation>,
    battery_revision: u64,
    enumerated: [bool; Source::ALL.len()],
}

impl Inventory {
    pub fn complete(&mut self, source: Source) {
        self.enumerated[source as usize] = true;
    }

    pub fn stopped(&mut self, source: Source) {
        self.enumerated[source as usize] = false;
    }

    pub fn ready(&self) -> bool {
        self.enumerated == [true; Source::ALL.len()]
    }

    pub fn online(&self) -> Vec<Device> {
        let mut groups = BTreeMap::<&str, Vec<_>>::new();
        for ((source, _), endpoint) in &self.endpoints {
            groups
                .entry(&endpoint.endpoint.physical_id)
                .or_default()
                .push((*source, endpoint));
        }
        groups
            .into_iter()
            .filter_map(|(id, group)| {
                aggregate(id, group.into_iter()).filter(|device| device.connected)
            })
            .collect()
    }

    fn device(&self, id: &str) -> Option<Device> {
        aggregate(
            id,
            self.endpoints.iter().filter_map(|((source, _), observed)| {
                (observed.endpoint.physical_id == id).then_some((*source, observed))
            }),
        )
    }

    /// A changed ContainerId can affect both the old and new physical device.
    /// Event action is completely determined by the resulting connected bit.
    pub fn change(
        &mut self,
        key: (Source, String),
        endpoint: Option<Endpoint>,
        mut emit: impl FnMut(Device),
    ) {
        let mut affected = Vec::new();
        let previous = self.endpoints.get(&key);
        if self.ready() {
            let old = previous.map(|e| &e.endpoint.physical_id);
            let new = endpoint.as_ref().map(|e| &e.physical_id);
            for id in old.into_iter().chain(new.filter(|id| Some(*id) != old)) {
                affected.push((id.clone(), self.device(id)));
            }
        }
        if let Some(endpoint) = endpoint {
            let mut battery_revision = previous.map_or(0, |e| e.battery_revision);
            if endpoint.battery.is_some()
                && previous.and_then(|e| e.endpoint.battery) != endpoint.battery
            {
                self.battery_revision += 1;
                battery_revision = self.battery_revision;
            }
            self.endpoints.insert(
                key,
                Observation {
                    endpoint,
                    battery_revision,
                },
            );
        } else {
            self.endpoints.remove(&key);
        }
        for (id, before) in affected {
            let was_online = before.as_ref().is_some_and(|d| d.connected);
            match self.device(&id) {
                Some(after)
                    if after.connected != was_online
                        || (after.connected
                            && after.battery.is_some()
                            && before.as_ref().and_then(|d| d.battery) != after.battery) =>
                {
                    emit(after);
                }
                None if was_online => {
                    if let Some(mut removed) = before {
                        removed.connected = false;
                        emit(removed);
                    }
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(name: &str, connected: bool, battery: Option<u8>) -> Endpoint {
        Endpoint {
            physical_id: "headset-container".into(),
            name: name.into(),
            kind: Kind::classify(Source::Paired, name, ""),
            connected,
            battery,
        }
    }

    #[test]
    fn paired_render_and_capture_share_one_stable_id_and_friendly_name() {
        let guid = GUID::from_u128(0x12345678_abcd_4321_8888_001122334455);
        let mut inventory = Inventory::default();
        for (source, id, name) in [
            (Source::Capture, "hfp", "Headset Microphone"),
            (Source::Render, "a2dp", "Stereo"),
            (Source::Paired, "aep", "AirPods"),
        ] {
            let mut e = endpoint(
                name,
                source != Source::Paired,
                (source == Source::Paired).then_some(0),
            );
            e.physical_id = physical_id(Some(guid), id);
            inventory.change((source, id.into()), Some(e), |_| panic!("baseline event"));
        }
        assert_eq!(
            inventory.online(),
            [Device {
                id: format!("{guid:?}"),
                name: "AirPods".into(),
                kind: Kind::Headphones,
                connected: true,
                bluetooth: true,
                battery: Some(0),
            }]
        );
        assert_eq!(physical_id(Some(GUID::zeroed()), "a"), "a");
        assert_eq!(physical_id(None, "b"), "b");
        assert_eq!(
            physical_id(Some(GUID::from_u128(u64::MAX.into())), "jack"),
            "jack"
        );
    }

    #[test]
    fn enumeration_is_silent_and_only_physical_edges_or_known_battery_changes_notify() {
        let mut inventory = Inventory::default();
        let mut events = Vec::new();
        let aep = (Source::Paired, "aep".to_owned());
        let audio = (Source::Render, "out".to_owned());
        let mic = (Source::Capture, "mic".to_owned());
        let headset = |connected, battery| Some(endpoint("Buds", connected, battery));
        inventory.change(aep.clone(), headset(false, None), |d| events.push(d));
        inventory.complete(Source::Paired);
        inventory.change(aep.clone(), headset(true, Some(42)), |d| events.push(d));
        inventory.change(audio.clone(), headset(true, None), |d| events.push(d));
        inventory.complete(Source::Render);
        inventory.change(mic.clone(), headset(true, None), |d| events.push(d));
        inventory.complete(Source::Capture);
        assert!(inventory.ready() && events.is_empty());
        inventory.change(mic, None, |d| events.push(d));
        inventory.change(aep.clone(), headset(false, None), |d| events.push(d));
        assert!(events.is_empty());
        inventory.change(audio.clone(), None, |d| events.push(d)); // last online endpoint
        assert!(inventory.online().is_empty());
        inventory.change(audio.clone(), headset(true, None), |d| events.push(d));
        inventory.change(aep.clone(), headset(true, None), |d| events.push(d));
        inventory.change(aep.clone(), headset(true, Some(80)), |d| events.push(d));
        inventory.change(aep.clone(), headset(true, Some(80)), |d| events.push(d));
        inventory.change(aep.clone(), headset(true, Some(79)), |d| events.push(d));
        inventory.change(aep, None, |d| events.push(d));
        inventory.change(audio, None, |d| events.push(d)); // remove last record
        assert_eq!(
            events
                .iter()
                .map(|d| (d.connected, d.battery))
                .collect::<Vec<_>>(),
            [
                (false, None),
                (true, None),
                (true, Some(80)),
                (true, Some(79)),
                (false, None),
            ]
        );
        assert!(
            events
                .iter()
                .all(|d| d.id == "headset-container" && !d.name.is_empty())
        );
    }

    #[test]
    fn a_late_container_id_moves_the_endpoint_out_of_its_fallback_group() {
        let mut inventory = Inventory::default();
        let key = (Source::Render, "interface-id".to_owned());
        let mut before = endpoint("", true, None);
        before.physical_id.clone_from(&key.1);
        inventory.change(key.clone(), Some(before), |_| unreachable!());
        for source in Source::ALL {
            inventory.complete(source);
        }
        let mut events = Vec::new();
        inventory.change(key, Some(endpoint("USB Headset", true, None)), |d| {
            events.push(d)
        });
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].name, "bluetooth");
        assert!(!events[0].connected);
        assert!(events[1].connected);
        assert_eq!(inventory.online(), &events[1..]);
    }

    #[test]
    fn newest_charge_wins_across_classic_and_le_without_replaying_stale_readings() {
        let mut inventory = Inventory::default();
        let classic = (Source::Paired, "classic".to_owned());
        let le = (Source::Paired, "le".to_owned());
        inventory.change(
            classic.clone(),
            Some(endpoint("Buds", true, Some(90))),
            |_| unreachable!(),
        );
        inventory.change(
            le.clone(),
            Some(endpoint("Buds", true, None)),
            |_| unreachable!(),
        );
        for source in Source::ALL {
            inventory.complete(source);
        }
        let mut charges = Vec::new();
        for (key, value) in [
            (le.clone(), 89),
            (classic.clone(), 90),
            (classic, 88),
            (le, 89),
        ] {
            inventory.change(key, Some(endpoint("Buds", true, Some(value))), |d| {
                charges.push(d.battery)
            });
        }
        assert_eq!(charges, [Some(89), Some(88)]);
        assert_eq!(inventory.online()[0].battery, Some(88));
    }

    #[test]
    fn kind_uses_categories_names_and_interface_classes() {
        for (source, name, category, expected) in [
            (Source::Render, "USB DAC", "", "speaker"),
            (Source::Capture, "USB ADC", "", "microphone"),
            (Source::Paired, "Pixel", "Phone.SmartPhone", "phone"),
            (Source::Paired, "Office", "Video.Webcam", "camera"),
            (Source::Paired, "Input", "Audio.Microphone", "microphone"),
            (Source::Paired, "Portable", "Audio.Speaker", "speaker"),
            (Source::Paired, "Keyboard", "", "bluetooth"),
            (Source::Capture, "耳麦", "", "headphones"),
            (Source::Paired, "耳机", "", "headphones"),
            (Source::Paired, "Studio", "Audio.Headphone", "headphones"),
            (Source::Render, "Galaxy Buds", "", "headphones"),
            (Source::Capture, "EARBUDS Microphone", "", "headphones"),
            (Source::Render, "Hands-Free Headset", "", "headphones"),
        ] {
            assert_eq!(
                Kind::classify(source, name, category).as_str(),
                expected,
                "{source:?} {name} {category}"
            );
        }
    }
}
