use std::{
    ffi::c_void,
    ptr,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSession,
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackControls as PlaybackControls,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
        IGlobalSystemMediaTransportControlsSessionManagerStatics as ManagerStatics,
    },
    Storage::Streams::{
        DataReader, IDataReaderFactory, IRandomAccessStreamReference, InputStreamOptions,
    },
    Win32::Foundation::{
        E_ABORT, E_OUTOFMEMORY, E_UNEXPECTED, ERROR_CANCELLED, ERROR_TIMEOUT, S_OK,
    },
    core::{Error, HRESULT, Interface, Result, Type, factory},
};

use crate::runtime::{Wait, wait_op};

pub(crate) type Manager = GlobalSystemMediaTransportControlsSessionManager;
pub(crate) type Session = GlobalSystemMediaTransportControlsSession;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Command {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Seek(f64),
}

#[derive(Debug)]
pub(crate) struct Track {
    pub app_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<Vec<u8>>,
}

#[derive(Debug)]
pub(crate) struct State {
    pub track: Arc<Track>,
    pub status: &'static str,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_toggle: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    timeline: Timeline,
}

impl State {
    pub fn position(&self) -> f64 {
        self.timeline
            .position_at(self.status == "playing", utc_ticks())
    }

    pub fn duration(&self) -> f64 {
        self.timeline.duration
    }
}

pub(crate) fn manager(wait: &Wait) -> Result<Manager> {
    wait.check()?;
    let factory = factory::<Manager, ManagerStatics>()?;
    // SAFETY: RequestAsync returns the owned operation of precisely this projected method.
    let operation = unsafe {
        factory_call(Manager::RequestAsync, |out| {
            (factory.vtable().RequestAsync)(factory.as_raw(), out)
        })
    }?;
    wait_op!(wait, operation)
}

// The generated static methods retain an agile factory for the lifetime of the process.
// Call the same ABI on a scoped factory so a DLL reload releases that reference too.
unsafe fn factory_call<T: Interface>(
    _projected_method: impl FnOnce() -> Result<T>,
    invoke: impl FnOnce(*mut *mut c_void) -> HRESULT,
) -> Result<T> {
    let mut out = ptr::null_mut();
    invoke(&mut out).ok()?;
    // SAFETY: The caller matched the vtable slot's owned result to its projection.
    unsafe { T::from_abi(out) }
}

// windows-core 0.62 projects a successful null interface as Error::empty() (S_OK).
fn nullable<T>(value: Result<T>) -> Result<Option<T>> {
    match value {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == S_OK => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn session(manager: &Manager) -> Result<Option<Session>> {
    nullable(manager.GetCurrentSession())
}

pub(crate) fn snapshot(session: &Session, wait: &Wait, track: Option<Arc<Track>>) -> Result<State> {
    let track = match track {
        Some(track) => track,
        None => {
            let properties = wait_op!(wait, session.TryGetMediaPropertiesAsync()?)?;
            Arc::new(Track {
                app_id: session
                    .SourceAppUserModelId()
                    .unwrap_or_default()
                    .to_string_lossy(),
                title: properties.Title()?.to_string_lossy(),
                artist: properties.Artist()?.to_string_lossy(),
                album: properties.AlbumTitle()?.to_string_lossy(),
                cover: optional_cover(properties.Thumbnail(), wait)?,
            })
        }
    };
    let playback = session.GetPlaybackInfo()?;
    let status = status_name(playback.PlaybackStatus()?)?;
    let controls = playback.Controls()?;
    let play_pause = PlayPauseControls::read(&controls)?;
    let timeline = session.GetTimelineProperties()?;

    Ok(State {
        track,
        status,
        can_play: play_pause.play,
        can_pause: play_pause.pause,
        can_toggle: play_pause.can_toggle(status == "playing"),
        can_next: controls.IsNextEnabled()?,
        can_previous: controls.IsPreviousEnabled()?,
        can_seek: controls.IsPlaybackPositionEnabled()?,
        timeline: Timeline::from_ticks(
            timeline.StartTime()?.Duration,
            timeline.EndTime()?.Duration,
            timeline.Position()?.Duration,
            timeline.LastUpdatedTime()?.UniversalTime,
        ),
    })
}

fn status_name(status: PlaybackStatus) -> Result<&'static str> {
    match status {
        PlaybackStatus::Closed => Ok("closed"),
        PlaybackStatus::Opened => Ok("opened"),
        PlaybackStatus::Changing => Ok("changing"),
        PlaybackStatus::Stopped => Ok("stopped"),
        PlaybackStatus::Playing => Ok("playing"),
        PlaybackStatus::Paused => Ok("paused"),
        _ => Err(Error::new(
            E_UNEXPECTED,
            "Unrecognized GSMTC playback status",
        )),
    }
}

fn optional_cover(
    reference: Result<IRandomAccessStreamReference>,
    wait: &Wait,
) -> Result<Option<Vec<u8>>> {
    let result = reference.and_then(|r| read_cover(&r, wait));
    wait.check()?;
    match result {
        // A player may remove its thumbnail file before we open or finish reading it.
        Err(e)
            if ![
                E_ABORT,
                E_OUTOFMEMORY,
                ERROR_TIMEOUT.to_hresult(),
                ERROR_CANCELLED.to_hresult(),
            ]
            .contains(&e.code()) =>
        {
            Ok(None)
        }
        other => other,
    }
}

fn read_cover(reference: &IRandomAccessStreamReference, wait: &Wait) -> Result<Option<Vec<u8>>> {
    let stream = wait_op!(wait, reference.OpenReadAsync()?)?;
    let input = stream.GetInputStreamAt(0)?;
    let factory = factory::<DataReader, IDataReaderFactory>()?;
    // SAFETY: input is a live IInputStream. The successful factory call returns an owned DataReader.
    let reader = unsafe {
        factory_call(
            || DataReader::CreateDataReader(&input),
            |out| (factory.vtable().CreateDataReader)(factory.as_raw(), input.as_raw(), out),
        )
    }?;
    reader.SetInputStreamOptions(InputStreamOptions::Partial)?;

    let mut bytes = Vec::new();
    loop {
        let loaded = wait_op!(wait, reader.LoadAsync(64 * 1024)?)? as usize;
        if loaded == 0 {
            break;
        }
        let start = bytes.len();
        bytes.try_reserve(loaded).map_err(|_| E_OUTOFMEMORY)?;
        bytes.resize(start + loaded, 0);
        reader.ReadBytes(&mut bytes[start..])?;
    }
    Ok((!bytes.is_empty()).then_some(bytes))
}

struct PlayPauseControls {
    play: bool,
    pause: bool,
    native_toggle: bool,
}

impl PlayPauseControls {
    fn read(controls: &PlaybackControls) -> Result<Self> {
        Ok(Self {
            play: controls.IsPlayEnabled()?,
            pause: controls.IsPauseEnabled()?,
            native_toggle: controls.IsPlayPauseToggleEnabled()?,
        })
    }

    fn can_toggle(&self, playing: bool) -> bool {
        self.native_toggle || if playing { self.pause } else { self.play }
    }
}

fn toggle_command(
    native: bool,
    status: impl FnOnce() -> Result<PlaybackStatus>,
) -> Result<Command> {
    if native {
        Ok(Command::Toggle)
    } else if status()? == PlaybackStatus::Playing {
        Ok(Command::Pause)
    } else {
        Ok(Command::Play)
    }
}

pub(crate) fn control(session: &Session, command: Command, wait: &Wait) -> Result<bool> {
    let command = if let Command::Toggle = command {
        let playback = session.GetPlaybackInfo()?;
        toggle_command(playback.Controls()?.IsPlayPauseToggleEnabled()?, || {
            playback.PlaybackStatus()
        })?
    } else {
        command
    };
    wait_op!(
        wait,
        match command {
            Command::Play => session.TryPlayAsync(),
            Command::Pause => session.TryPauseAsync(),
            Command::Toggle => session.TryTogglePlayPauseAsync(),
            Command::Next => session.TrySkipNextAsync(),
            Command::Previous => session.TrySkipPreviousAsync(),
            Command::Seek(seconds) => {
                let start = session.GetTimelineProperties()?.StartTime()?.Duration;
                session.TryChangePlaybackPositionAsync(seek_ticks(start, seconds))
            }
        }?
    )
}

const TICKS_PER_SECOND: f64 = 10_000_000.0;

fn seek_ticks(start: i64, seconds: f64) -> i64 {
    // The positive offset may span the full unsigned range when StartTime is negative.
    start.saturating_add_unsigned((seconds * TICKS_PER_SECOND).round() as u64)
}

fn utc_ticks() -> i64 {
    // WinRT DateTime counts 100 ns intervals since 1601-01-01 UTC.
    let epoch = UNIX_EPOCH - Duration::from_secs(11_644_473_600);
    let nanos = epoch.elapsed().unwrap_or_default().as_nanos();
    i64::try_from(nanos / 100).unwrap_or(i64::MAX)
}

#[derive(Debug)]
struct Timeline {
    relative_ticks: i128,
    duration: f64,
    last_updated: i64,
}

impl Timeline {
    fn from_ticks(start: i64, end: i64, position: i64, last_updated: i64) -> Self {
        Self {
            relative_ticks: i128::from(position) - i128::from(start),
            duration: (i128::from(end) - i128::from(start)).max(0) as f64 / TICKS_PER_SECOND,
            last_updated,
        }
    }

    fn position_at(&self, playing: bool, now: i64) -> f64 {
        if !playing || self.last_updated <= 0 {
            return self.relative_ticks.max(0) as f64 / TICKS_PER_SECOND;
        }
        let extrapolated = self.relative_ticks + i128::from(now) - i128::from(self.last_updated);
        let position = extrapolated.max(0) as f64 / TICKS_PER_SECOND;
        if self.duration > 0.0 {
            position.min(self.duration)
        } else {
            position
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::E_POINTER;

    #[test]
    fn cover_stream_preserves_binary_bytes_across_reads_and_empty_is_absent() -> Result<()> {
        use crate::{
            callbacks::Callbacks,
            runtime::{Apartment, Event},
        };
        use windows::{
            Storage::Streams::{
                DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
            },
            Win32::System::Com::COINIT_MULTITHREADED,
            core::Interface,
        };

        let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
        let callbacks = Callbacks::new()?;
        let stop = Event::new(true)?;
        let wait = Wait::new(&callbacks, &stop);
        for len in [0, 3, 2 * 64 * 1024 + 17] {
            let data: Vec<u8> = (0..len).map(|i| (i * 127) as u8).collect();
            let stream = InMemoryRandomAccessStream::new()?;
            if !data.is_empty() {
                let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
                writer.WriteBytes(&data)?;
                assert_eq!(wait_op!(&wait, writer.StoreAsync()?)? as usize, data.len());
                writer.DetachStream()?;
            }
            let reference = RandomAccessStreamReference::CreateFromStream(&stream)?.cast()?;
            assert_eq!(
                optional_cover(Ok(reference), &wait)?,
                (!data.is_empty()).then_some(data)
            );
        }
        Ok(())
    }

    #[test]
    fn lost_artwork_is_optional_but_cancellation_and_timeout_interrupt_the_snapshot() -> Result<()>
    {
        use crate::{
            callbacks::Callbacks,
            runtime::{Apartment, Event},
        };
        use windows::Win32::{
            Foundation::{E_FAIL, ERROR_FILE_NOT_FOUND},
            System::Com::COINIT_MULTITHREADED,
        };
        let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
        let callbacks = Callbacks::new()?;
        let stop = Event::new(true)?;
        let wait = Wait::new(&callbacks, &stop);
        for hr in [E_FAIL, ERROR_FILE_NOT_FOUND.to_hresult()] {
            assert_eq!(optional_cover(Err(hr.into()), &wait)?, None);
        }
        for hr in [E_ABORT, E_OUTOFMEMORY, ERROR_TIMEOUT.to_hresult()] {
            assert_eq!(
                optional_cover(Err(hr.into()), &wait).unwrap_err().code(),
                hr
            );
        }
        stop.signal();
        assert_eq!(
            optional_cover(Err(E_FAIL.into()), &wait)
                .unwrap_err()
                .code(),
            E_ABORT
        );
        Ok(())
    }

    #[test]
    fn only_a_successful_null_interface_is_absent() {
        assert_eq!(nullable(Ok(7)).unwrap(), Some(7));
        assert_eq!(nullable::<u8>(Err(Error::empty())).unwrap(), None);
        assert_eq!(
            nullable::<u8>(Err(E_POINTER.into())).unwrap_err().code(),
            E_POINTER
        );
    }

    #[test]
    fn maps_all_six_playback_states() {
        for (status, name) in [
            (PlaybackStatus::Closed, "closed"),
            (PlaybackStatus::Opened, "opened"),
            (PlaybackStatus::Changing, "changing"),
            (PlaybackStatus::Stopped, "stopped"),
            (PlaybackStatus::Playing, "playing"),
            (PlaybackStatus::Paused, "paused"),
        ] {
            assert_eq!(status_name(status).unwrap(), name);
        }
        assert_eq!(
            status_name(PlaybackStatus(99)).unwrap_err().code(),
            E_UNEXPECTED
        );
    }

    #[test]
    fn toggle_capability_and_command_follow_the_playback_state() {
        for play in [false, true] {
            for pause in [false, true] {
                let mut controls = PlayPauseControls {
                    play,
                    pause,
                    native_toggle: true,
                };
                for playing in [true, false] {
                    assert!(controls.can_toggle(playing));
                }
                controls.native_toggle = false;
                assert_eq!(controls.can_toggle(true), pause);
                assert_eq!(controls.can_toggle(false), play);
            }
        }
        assert_eq!(
            toggle_command(true, || panic!("native toggle needs no playback status")).unwrap(),
            Command::Toggle
        );
        assert_eq!(
            toggle_command(false, || Ok(PlaybackStatus::Playing)).unwrap(),
            Command::Pause
        );
        assert_eq!(
            toggle_command(false, || Ok(PlaybackStatus::Paused)).unwrap(),
            Command::Play
        );
    }

    #[test]
    fn timeline_is_relative_to_start_and_advances_only_during_playback() {
        let second = 10_000_000;
        let timeline = Timeline::from_ticks(-2 * second, 8 * second, second, 20 * second);
        assert_eq!(timeline.duration, 10.0);
        assert_eq!(timeline.position_at(false, 22 * second), 3.0);
        assert_eq!(timeline.position_at(true, 22 * second), 5.0);
        assert_eq!(timeline.position_at(true, 19 * second), 2.0);
        assert_eq!(timeline.position_at(true, second), 0.0);
        assert_eq!(timeline.position_at(true, 40 * second), 10.0);
        for updated in [0, -second] {
            let timeline = Timeline::from_ticks(0, 0, second, updated);
            assert_eq!(timeline.position_at(true, 22 * second), 1.0);
        }
    }

    #[test]
    fn timeline_handles_empty_ranges_and_extreme_ticks() {
        let unknown_duration = Timeline::from_ticks(5, -1, -3, 1);
        assert_eq!(unknown_duration.duration, 0.0);
        assert_eq!(unknown_duration.position_at(false, 1), 0.0);
        assert_eq!(unknown_duration.position_at(true, 10_000_001), 0.9999992);
        let paused = Timeline::from_ticks(10, 20, 30, 1);
        assert_eq!(paused.position_at(false, 12), 20.0 / TICKS_PER_SECOND);
        let full_range = Timeline::from_ticks(i64::MIN, i64::MAX, i64::MAX, 1);
        assert_eq!(full_range.duration, u64::MAX as f64 / TICKS_PER_SECOND);
        assert_eq!(full_range.position_at(true, i64::MAX), full_range.duration);
        let last_tick = Timeline::from_ticks(i64::MAX - 1, i64::MAX, i64::MAX, 0);
        assert_eq!(last_tick.position_at(false, 0), 1.0 / TICKS_PER_SECOND);
    }

    #[test]
    fn seek_adds_the_offset_before_saturating() {
        assert_eq!(seek_ticks(-10_000_000, 1.25), 2_500_000);
        assert_eq!(seek_ticks(10, 0.000_000_06), 11);
        assert_eq!(seek_ticks(i64::MAX - 2, 0.0), i64::MAX - 2);
        assert_eq!(
            seek_ticks(i64::MIN, (1_u64 << 63) as f64 / TICKS_PER_SECOND),
            0
        );
        assert_eq!(seek_ticks(i64::MAX - 1, 1.0), i64::MAX);
        assert_eq!(seek_ticks(i64::MIN, f64::MAX), i64::MAX);
    }
}
