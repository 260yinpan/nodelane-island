use std::{
    fmt::{self, Write as _},
    fs::{self, File},
    io::{self, Write as _},
    path::Path,
    sync::mpsc::{self, SyncSender},
    thread::{self, JoinHandle},
    time::SystemTime,
};
use tracing::{
    Event, Level, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Id, Record},
};

struct SubscriberLog(SyncSender<Option<String>>);
struct Fields(String);

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for SubscriberLog {
    fn enabled(&self, meta: &Metadata<'_>) -> bool {
        meta.is_event() && *meta.level() <= Level::DEBUG
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let mut fields = Fields(format!(
            "{}.{:03} {} {}",
            now.as_secs(),
            now.subsec_millis(),
            event.metadata().level(),
            event.metadata().target()
        ));
        event.record(&mut fields);
        let _ = self.0.try_send(Some(fields.0));
    }
}

pub(crate) struct Log {
    queue: SyncSender<Option<String>>,
    writer: JoinHandle<io::Result<()>>,
}

impl Log {
    pub fn start(dir: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(dir)?;
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(dir.join("island.log"))?;
        let (queue, rx) = mpsc::sync_channel(512);
        let writer = thread::Builder::new()
            .name("Island log".into())
            .spawn(move || {
                while let Ok(Some(line)) = rx.recv() {
                    writeln!(file, "{line}")?;
                }
                file.flush()
            })?;
        tracing::subscriber::set_global_default(SubscriberLog(queue.clone()))?;
        Ok(Self { queue, writer })
    }

    pub fn finish(self) -> io::Result<()> {
        let _ = self.queue.send(None);
        self.writer
            .join()
            .map_err(|_| io::Error::other("log writer panicked"))?
    }
}
