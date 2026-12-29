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

#[cfg(test)]
mod tests {
    use super::ProgressJournal;
    use std::{
        env, fs,
        path::Path,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    const CHILD_PATH_ENV: &str = "SSX_PROGRESS_TEST_CHILD_PATH";

    #[test]
    fn progress_journal_child_writer() {
        if let Some(path) = env::var_os(CHILD_PATH_ENV) {
            let mut journal = ProgressJournal::create(Path::new(&path));
            journal.mark("test_start");
            journal.mark("test_finish");
            // Skip unwinding to test the records after abrupt process exit.
            std::process::exit(86);
        }
    }

    #[test]
    fn synced_progress_survives_writer_process_exit() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "ssx-progress-survival-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("progress.jsonl");
        let child = Command::new(env::current_exe().unwrap())
            .arg("progress_journal_child_writer")
            .env(CHILD_PATH_ENV, &path)
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(86));
        let rows = fs::read_to_string(&path).unwrap();
        let rows: Vec<_> = rows.lines().collect();
        assert_eq!(rows.len(), 2);
        for (row, phase) in rows.iter().zip(["test_start", "test_finish"]) {
            let prefix = format!("{{\"phase\":\"{phase}\",\"elapsed_ms\":");
            let elapsed = row
                .strip_prefix(&prefix)
                .unwrap()
                .strip_suffix('}')
                .unwrap();
            assert!(elapsed.parse::<u128>().is_ok());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
