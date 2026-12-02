use super::*;

/// Match native archive filenames against this logical tab's durable lineage.
/// No archive is opened, read, decompressed, renamed or passed to a native writer.
fn prior_archive(profile: &Path, history: &[String]) -> std::io::Result<Option<String>> {
    if !profile.is_absolute() || !profile.is_dir() {
        return Err(std::io::Error::other("native profile unavailable"));
    }
    let entries = match std::fs::read_dir(profile.join("archived_sessions")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut newest: Option<usize> = None;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(stem) = name.strip_suffix(".jsonl.zst").or_else(|| name.strip_suffix(".jsonl")) else { continue };
        let Some(suffix) = stem.strip_prefix("rollout-") else { continue };
        let Some(start) = suffix.len().checked_sub(36) else { continue };
        let Some(candidate) = suffix.get(start..) else { continue };
        if !suffix[..start].ends_with('-') || uuid::Uuid::parse_str(candidate).is_err() { continue; }
        if let Some(position) = history.iter().rposition(|old| old.eq_ignore_ascii_case(candidate)) {
            if entry.file_type()?.is_file() {
                newest = Some(newest.map_or(position, |previous| previous.max(position)));
            }
        }
    }
    Ok(newest.map(|index| history[index].clone()))
}

impl Host {
    pub(super) fn inspect_native_archive(&self, command: &CommandEnvelope) -> CommandReceipt {
        let Some(id) = session_id_from(command) else { return self.reject(command, "invalid_argument", "session_id missing"); };
        let Some(session) = self.state.session(&id) else { return self.reject(command, "not_found", "session missing"); };
        let expected = command.payload["expected_native_id"].as_str();
        if session.provider != "codex" || session.context_lost_reason != "codex_rollout_missing"
            || expected.is_none_or(str::is_empty) || expected != session.native_session_id.as_deref()
        {
            return self.reject(command, "stale_binding", "адрес выбранной беседы изменился");
        }
        let (_, selected) = crate::backend::provider_identity("codex");
        let profile = if selected == "default" {
            std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(".codex"))
        } else {
            Some(PathBuf::from(selected))
        };
        let (status, previous) = match profile.and_then(|path| prior_archive(&path, &session.native_thread_history).ok()) {
            Some(Some(previous)) => ("found", Some(previous)),
            Some(None) => ("not_found", None),
            None => ("unknown", None),
        };
        let mut receipt = CommandReceipt::accepted(&command.request_id, &command.op, self.seq, "проверены имена архивных файлов профиля");
        receipt.result = serde_json::json!({"session_id":id, "expected_native_id":expected, "status":status, "previous_native_id":previous});
        receipt
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_archive_metadata_requires_an_exact_prior_id_of_the_selected_tab() {
        let tmp = tempfile::tempdir().unwrap();
        let archive = tmp.path().join("archived_sessions");
        let older = "01234567-89ab-4cde-8123-456789abcdef";
        let newer = "12345678-9abc-4def-8123-456789abcdef";
        assert_eq!(prior_archive(tmp.path(), &[older.into()]).unwrap(), None);
        std::fs::create_dir(&archive).unwrap();
        for (id, ext) in [(older, "jsonl"), (newer, "jsonl.zst")] {
            std::fs::write(archive.join(format!("rollout-2000-01-01T10-00-00-{id}.{ext}")), b"unreadable as rollout").unwrap();
        }
        assert_eq!(prior_archive(tmp.path(), &[older.into(), newer.into()]).unwrap().as_deref(), Some(newer));
        assert_eq!(prior_archive(tmp.path(), &[]).unwrap(), None);
        assert!(prior_archive(&tmp.path().join("no-profile"), &[older.into()]).is_err());
    }
}
