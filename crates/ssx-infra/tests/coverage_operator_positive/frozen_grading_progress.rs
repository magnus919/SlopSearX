use std::{
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::Instant,
};

pub(crate) struct ProgressJournal {
    started: Instant,
    file: File,
}

impl ProgressJournal {
    pub(crate) fn create(path: &Path) -> Self {
        let file = OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap();
        file.sync_all().unwrap();
        Self {
            started: Instant::now(),
            file,
        }
    }

    pub(crate) fn mark(&mut self, phase: &'static str) {
        writeln!(
            self.file,
            "{{\"phase\":\"{phase}\",\"elapsed_ms\":{}}}",
            self.started.elapsed().as_millis()
        )
        .unwrap();
        self.file.sync_all().unwrap();
    }
}
