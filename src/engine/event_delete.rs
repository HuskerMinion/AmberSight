//! Deleting one event by hand (`DELETE /api/events/:id`: admins, and operators
//! with the delete_events right on their cameras): its row and
//! the rows that belong to it (AI review, faces and plates nobody named or
//! knows, search fingerprints), and its own files in the data folder: the
//! picture, a saved clip and the frames AI checked. Recordings stay (other
//! events and the timeline play from them), and so do copies already made to
//! another folder (event copy, off-site backup).
//!
//! File paths are made only from the data folder and the event id (letters,
//! digits, '-' and '_': nothing that can climb out of a folder), the same
//! paths the server reads them from (`event_thumb`, `clip_file_path`). A path
//! the database holds for an old clip is never removed: when a file is still
//! there it is named in the answer instead.

use super::*;

/// What became of an event deleted by hand.
#[derive(Debug)]
pub enum Deleted {
    /// Gone, with the names of its files that could not be removed or may
    /// still be on a folder that could not be reached (names only, no paths).
    Done { ev: Event, files_left: Vec<String> },
    /// No such event, or one of a camera the caller may not see.
    NotFound,
    /// Kept ("Keep forever"): refused until it is no longer kept.
    Protected,
    /// Ended moments ago: what is done when an event ends (faces, plates,
    /// the AI review, a saved clip) may still be written for it.
    Finishing,
}

/// How long after its end an event may not be deleted (`Deleted::Finishing`).
pub const FINISH_GRACE_S: i64 = 60;

/// An event id as the server makes them: no dots or slashes, so it can be
/// joined to a folder name.
pub fn good_event_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl Engine {
    /// Deletes event `id` and what belongs only to it, unless it is kept.
    /// `may_see`: whether the caller may see a camera (by name); an event of
    /// another camera is answered as not found. `deleted` runs once the row
    /// is gone, before the files are removed (the audit line: written even
    /// when whoever asked has stopped waiting).
    pub fn delete_event_by_hand(&self, id: &str, may_see: &dyn Fn(&str) -> bool, deleted: &dyn Fn(&Event)) -> anyhow::Result<Deleted> {
        if !good_event_id(id) {
            return Ok(Deleted::NotFound);
        }
        let Some(ev) = self.db.get_event(id)? else { return Ok(Deleted::NotFound) };
        if !may_see(&ev.camera) {
            return Ok(Deleted::NotFound);
        }
        if ev.protect {
            return Ok(Deleted::Protected);
        }
        // (An end in the future, a camera clock ahead, or a broken value does not
        // count: only an event that really ended under a minute ago waits.)
        // Still being finished (its row comes first; a card import's end is long past): waits too.
        if self.is_finalizing(id) || (0..FINISH_GRACE_S).contains(&chrono::Utc::now().timestamp().saturating_sub(ev.end)) {
            return Ok(Deleted::Finishing);
        }
        // (Only while still not kept: a keep made meanwhile wins.)
        if !self.db.delete_event_unprotected(id)? {
            return Ok(match self.db.get_event(id)? {
                Some(e) if e.protect => Deleted::Protected,
                _ => Deleted::NotFound,
            });
        }
        deleted(&ev);
        // Converted copies of its clip, and its messages kept for apps that come back.
        crate::transcode::cache::forget_event(id);
        crate::alerts_ws::forget_event(id);
        let files_left = remove_own_files(&self.data_dir, &ev);
        Ok(Deleted::Done { ev, files_left })
    }
}

/// Removes the event's files; returns the names of those that may be left.
fn remove_own_files(data_dir: &std::path::Path, ev: &Event) -> Vec<String> {
    let id = &ev.id;
    let (clips, thumbs) = (data_dir.join("clips"), data_dir.join("thumbs"));
    let mut left = Vec::new();
    // (name, folder, whether the event says it has this file)
    let files = [(format!("{id}.mp4"), &clips, false), (format!("{id}.start"), &clips, false), (format!("{id}.jpg"), &thumbs, ev.thumb.is_some())];
    for (name, dir, expected) in files {
        if let Err(why) = remove_file_here(&dir.join(&name), expected) {
            warn!("event {id} deleted, but its file {name} was not removed: {why}");
            left.push(name);
        }
    }
    // The frames AI checked: a folder of its own.
    let ai = thumbs.join("ai").join(id);
    let gone = match std::fs::symlink_metadata(&ai) {
        // (A link is removed itself, never what it points to.)
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(&ai),
        Ok(_) => std::fs::remove_file(&ai),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    };
    if let Err(why) = gone {
        warn!("event {id} deleted, but its AI frames were not removed: {why}");
        left.push(format!("ai/{id}"));
    }
    // An event of the old recording pipeline holds its clip's path. It is
    // served from the clips folder (removed above); a file still at a path
    // the database names is somewhere else, and is not touched.
    if let Some(p) = ev.clip.as_deref().filter(|c| !c.starts_with("/api/")).map(std::path::Path::new).filter(|p| p.is_absolute()) {
        if std::fs::symlink_metadata(p).is_ok() {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            warn!("event {id} deleted; its old clip path is outside the clips folder and was not removed ({name})");
            left.push(name);
        }
    }
    left
}

/// Removes one file (a link: the link itself). Not there: fine, unless the
/// event says it has it and its folder is missing (a share that is not
/// mounted may still hold it).
fn remove_file_here(path: &std::path::Path, expected: bool) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Err(std::io::Error::other("a folder has that name")),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if expected && !path.parent().is_some_and(|d| d.is_dir()) {
                Err(std::io::Error::other("its folder could not be reached"))
            } else {
                Ok(())
            }
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An engine whose data folder is a fresh one of its own.
    fn engine(tag: &str) -> (Arc<Engine>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("ambersight-evdel-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("clips")).unwrap();
        std::fs::create_dir_all(dir.join("thumbs").join("ai")).unwrap();
        let mut e = Engine::for_test(toml::from_str("").unwrap());
        Arc::get_mut(&mut e).unwrap().data_dir = dir.clone();
        (e, dir)
    }

    fn ev(id: &str, camera: &str, protect: bool) -> Event {
        Event { id: id.into(), camera_id: 0, camera: camera.into(), start: 1_700_000_000, end: 1_700_000_012, score: 0.5, clip: Some(format!("/api/clips/{id}")), thumb: Some(id.into()), objects: vec!["person".into()], protect }
    }

    #[test]
    fn deletes_the_event_its_rows_and_its_own_files_only() {
        let (e, dir) = engine("all");
        let id = "porch-1700000000";
        e.db.insert_event(&ev(id, "Porch", false)).unwrap();
        e.db.insert_event(&ev("porch-1700000100", "Porch", false)).unwrap();
        e.db.save_ai_review(id, "Porch", 1_700_000_000, true, "{}").unwrap();
        let files = [dir.join("clips").join(format!("{id}.mp4")), dir.join("clips").join(format!("{id}.start")), dir.join("thumbs").join(format!("{id}.jpg")), dir.join("thumbs/ai").join(id).join("0.jpg")];
        std::fs::create_dir_all(dir.join("thumbs/ai").join(id)).unwrap();
        for f in &files {
            std::fs::write(f, b"x").unwrap();
        }
        let other = dir.join("thumbs").join("porch-1700000100.jpg");
        std::fs::write(&other, b"x").unwrap();
        // (The row is already gone when `deleted` runs; the files not yet.)
        let seen = std::cell::Cell::new(0);
        let r = e
            .delete_event_by_hand(id, &|_| true, &|ev| {
                assert!(e.db.get_event(&ev.id).unwrap().is_none() && dir.join("thumbs").join(format!("{}.jpg", ev.id)).exists());
                seen.set(seen.get() + 1);
            })
            .unwrap();
        assert_eq!(seen.get(), 1);
        let Deleted::Done { ev, files_left } = r else { panic!("{r:?}") };
        assert_eq!((ev.camera.as_str(), files_left.len()), ("Porch", 0), "{files_left:?}");
        assert!(e.db.get_event(id).unwrap().is_none());
        assert!(e.db.ai_review(id).unwrap().is_none());
        for f in &files {
            assert!(!f.exists(), "{f:?}");
        }
        assert!(!dir.join("thumbs/ai").join(id).exists());
        assert!(other.exists() && e.db.get_event("porch-1700000100").unwrap().is_some(), "another event is not touched");
        // Again: not found.
        assert!(matches!(e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap(), Deleted::NotFound));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_kept_event_is_refused_and_nothing_goes() {
        let (e, dir) = engine("kept");
        let id = "porch-1700000000";
        e.db.insert_event(&ev(id, "Porch", true)).unwrap();
        let (clip, pic) = (dir.join("clips").join(format!("{id}.mp4")), dir.join("thumbs").join(format!("{id}.jpg")));
        std::fs::write(&clip, b"x").unwrap();
        std::fs::write(&pic, b"x").unwrap();
        assert!(matches!(e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap(), Deleted::Protected));
        assert!(e.db.get_event(id).unwrap().is_some() && clip.exists() && pic.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_card_recording_never_brings_a_deleted_or_changed_event_back() {
        let (e, dir) = engine("card");
        assert!(!e.db.set_event_clip_if_none("porch-5", "/api/clips/porch-5").unwrap(), "no row: none made");
        assert!(e.db.get_event("porch-5").unwrap().is_none());
        e.db.insert_event(&Event { clip: None, ..ev("porch-6", "Porch", false) }).unwrap();
        e.db.set_protect("porch-6", true).unwrap();
        assert!(e.db.set_event_clip_if_none("porch-6", "/api/clips/porch-6").unwrap());
        let got = e.db.get_event("porch-6").unwrap().unwrap();
        assert_eq!((got.clip.as_deref(), got.protect), (Some("/api/clips/porch-6"), true), "only the clip changes");
        assert!(!e.db.set_event_clip_if_none("porch-6", "/api/clips/other").unwrap(), "one it has stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_event_that_just_ended_is_refused_for_a_minute() {
        let (e, dir) = engine("fresh");
        let now = chrono::Utc::now().timestamp();
        let id = format!("porch-{}", now - 20);
        e.db.insert_event(&Event { start: now - 20, end: now - 5, ..ev(&id, "Porch", false) }).unwrap();
        let called = std::cell::Cell::new(false);
        assert!(matches!(e.delete_event_by_hand(&id, &|_| true, &|_| called.set(true)).unwrap(), Deleted::Finishing));
        assert!(e.db.get_event(&id).unwrap().is_some() && !called.get());
        // An end in the future (a camera clock ahead) or a broken one does not wait.
        for (n, end) in [(1, now + 3600), (2, i64::MAX), (3, i64::MIN)] {
            let id = format!("porch-{}", now - 100 - n);
            e.db.insert_event(&Event { start: now - 100 - n, end, ..ev(&id, "Porch", false) }).unwrap();
            assert!(matches!(e.delete_event_by_hand(&id, &|_| true, &|_| {}).unwrap(), Deleted::Done { .. }), "{end}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_event_being_finished_is_refused_until_it_is_done() {
        // A card import: its end is long past, but faces, plates and marks are
        // still written for it after its row.
        let (e, dir) = engine("finishing");
        let id = "porch-1700000000";
        e.db.insert_event(&ev(id, "Porch", false)).unwrap();
        {
            let _a = e.finalizing(id);
            assert!(e.is_finalizing(id) && !e.is_finalizing("porch-1700000100"));
            {
                // (Two at once: done only when both are.)
                let _b = e.finalizing(id);
            }
            assert!(e.is_finalizing(id));
            assert!(matches!(e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap(), Deleted::Finishing));
            assert!(e.db.get_event(id).unwrap().is_some());
        }
        assert!(!e.is_finalizing(id));
        // Gone on a panic too.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _a = e.finalizing(id);
            panic!("finishing failed");
        }));
        assert!(r.is_err() && !e.is_finalizing(id));
        assert!(matches!(e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap(), Deleted::Done { .. }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_camera_or_a_bad_id_is_not_found() {
        let (e, dir) = engine("cam");
        let id = "garage-1700000000";
        e.db.insert_event(&ev(id, "Garage", false)).unwrap();
        let pic = dir.join("thumbs").join(format!("{id}.jpg"));
        std::fs::write(&pic, b"x").unwrap();
        assert!(matches!(e.delete_event_by_hand(id, &|c| c == "Porch", &|_| {}).unwrap(), Deleted::NotFound));
        assert!(e.db.get_event(id).unwrap().is_some() && pic.exists());
        for bad in ["", "../x", "a/b", "a.b", "nope-1"] {
            assert!(matches!(e.delete_event_by_hand(bad, &|_| true, &|_| {}).unwrap(), Deleted::NotFound), "{bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_clip_path_outside_the_clips_folder_is_never_removed() {
        let (e, dir) = engine("outside");
        let outside = std::env::temp_dir().join(format!("ambersight-evdel-elsewhere-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        let file = outside.join("precious.mp4");
        std::fs::write(&file, b"x").unwrap();
        let id = "porch-1700000000";
        e.db.insert_event(&Event { clip: Some(file.to_string_lossy().into_owned()), ..ev(id, "Porch", false) }).unwrap();
        std::fs::write(dir.join("thumbs").join(format!("{id}.jpg")), b"x").unwrap();
        let Deleted::Done { files_left, .. } = e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap() else { panic!() };
        assert_eq!(files_left, vec!["precious.mp4".to_string()]);
        assert!(file.exists(), "not touched");
        assert!(e.db.get_event(id).unwrap().is_none(), "the row goes");
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_data_folder_is_removed_not_what_it_points_to() {
        let (e, dir) = engine("link");
        let outside = std::env::temp_dir().join(format!("ambersight-evdel-target-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("t.jpg"), b"x").unwrap();
        std::fs::write(outside.join("0.jpg"), b"x").unwrap();
        let id = "porch-1700000000";
        e.db.insert_event(&ev(id, "Porch", false)).unwrap();
        std::os::unix::fs::symlink(outside.join("t.jpg"), dir.join("thumbs").join(format!("{id}.jpg"))).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("thumbs/ai").join(id)).unwrap();
        let Deleted::Done { files_left, .. } = e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap() else { panic!() };
        assert!(files_left.is_empty(), "{files_left:?}");
        assert!(outside.join("t.jpg").exists() && outside.join("0.jpg").exists(), "the targets stay");
        assert!(std::fs::symlink_metadata(dir.join("thumbs").join(format!("{id}.jpg"))).is_err());
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_still_deletes_the_row() {
        // Already gone from a folder that is there: nothing left to say.
        let (e, dir) = engine("missing");
        e.db.insert_event(&ev("porch-1", "Porch", false)).unwrap();
        let Deleted::Done { files_left, .. } = e.delete_event_by_hand("porch-1", &|_| true, &|_| {}).unwrap() else { panic!() };
        assert!(files_left.is_empty(), "{files_left:?}");
        // Its folder cannot be reached (a share that is not mounted): named.
        e.db.insert_event(&ev("porch-2", "Porch", false)).unwrap();
        std::fs::remove_dir_all(dir.join("thumbs")).unwrap();
        let Deleted::Done { files_left, .. } = e.delete_event_by_hand("porch-2", &|_| true, &|_| {}).unwrap() else { panic!() };
        assert_eq!(files_left, vec!["porch-2.jpg".to_string()]);
        assert!(e.db.get_event("porch-2").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_will_not_go_is_named_and_the_row_still_goes() {
        use std::os::unix::fs::PermissionsExt;
        let (e, dir) = engine("perm");
        let id = "porch-1700000000";
        e.db.insert_event(&ev(id, "Porch", false)).unwrap();
        std::fs::write(dir.join("thumbs").join(format!("{id}.jpg")), b"x").unwrap();
        std::fs::set_permissions(dir.join("thumbs"), std::fs::Permissions::from_mode(0o555)).unwrap();
        // (Root removes it anyway: then nothing is left.)
        let root = std::fs::write(dir.join("thumbs").join("probe"), b"x").is_ok();
        let Deleted::Done { files_left, .. } = e.delete_event_by_hand(id, &|_| true, &|_| {}).unwrap() else { panic!() };
        std::fs::set_permissions(dir.join("thumbs"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if !root {
            assert_eq!(files_left, vec![format!("{id}.jpg")]);
        }
        assert!(e.db.get_event(id).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
