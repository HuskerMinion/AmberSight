//! Cameras switched off by hand (Home Assistant over MQTT, or the web page):
//! no recording, no motion or AI detection and no alerts, while the camera
//! stays connected (live view works and `online` tells the truth). A camera
//! that records starts its stream again once when switched (its recording
//! mode changes, as with a profile). A battery camera is not woken for its
//! motion while off.
//!
//! It goes through the same gates as a profile's per-camera overrides
//! (`camera_override`, `alerts_enabled`), on top of the shield, the
//! schedules and the profiles: off always wins, and switching on only takes
//! this block away. Kept in the database across restarts.

use super::*;

/// ui_kv scope: camera name -> "1" while switched off ("0" once on again:
/// ui_kv has no delete).
const SCOPE: &str = "camera_off";

impl Engine {
    /// Whether camera `name` is switched off.
    pub fn camera_off(&self, name: &str) -> bool {
        self.switched_off.lock().unwrap().contains(name)
    }

    /// Read the cameras switched off (at start). A name no camera has any
    /// more (removed while stopped, or a restored config with other cameras)
    /// is forgotten, so a camera added later under that name starts on.
    pub(super) fn load_switched_off(&self) {
        let names: HashSet<String> = self.config.lock().unwrap().cameras.iter().map(|c| c.name.clone()).collect();
        let rows = self.db.ui_scope(SCOPE).unwrap_or_default();
        let mut s = self.switched_off.lock().unwrap();
        for (cam, v) in rows {
            if v != "1" {
                continue;
            }
            if names.contains(&cam) {
                info!("camera '{cam}' starts switched off, as it was");
                s.insert(cam);
            } else {
                let _ = self.db.ui_put(SCOPE, &cam, "0");
            }
        }
    }

    /// A camera was removed: a new one given its name starts on.
    pub(super) fn forget_switched_off(&self, name: &str) {
        if self.switched_off.lock().unwrap().remove(name) {
            let _ = self.db.ui_put(SCOPE, name, "0");
        }
    }

    /// Switch camera `name` off (`off` true) or on again. `by` is who or what
    /// did it (a user name, "(mqtt)"), `why` an optional note; a change goes
    /// to the log and the audit log, and the cameras whose recording changes
    /// with it start again with it. Returns whether anything changed.
    /// A camera of that name no longer there (removed just before) is
    /// left alone: its name must not come back switched off.
    pub fn set_camera_off(self: &Arc<Engine>, name: &str, off: bool, by: &str, why: &str) -> bool {
        let changed = {
            // (With the lock a removal and a rename take, so neither runs in between.)
            let _naming = CAMERA_NAMING.lock().unwrap_or_else(|e| e.into_inner());
            if !self.cameras.read().unwrap().iter().flatten().any(|h| h.cfg.read().unwrap().name == name) {
                info!("camera '{name}' is not there (any more): not switched {}", if off { "off" } else { "on" });
                return false;
            }
            let mut s = self.switched_off.lock().unwrap();
            let changed = if off { s.insert(name.to_string()) } else { s.remove(name) };
            if changed {
                if let Err(e) = self.db.ui_put(SCOPE, name, if off { "1" } else { "0" }) {
                    warn!("could not save that camera '{name}' is switched {}: {e:#}", if off { "off" } else { "on" });
                }
            }
            changed
        };
        if changed {
            self.record_change(by, &format!("camera {name}: switched {}", if off { "off" } else { "on" }), why);
            // Recording follows (as with a profile's override), and a battery
            // camera's catching up from its card goes by when it was off.
            self.reapply_profile();
            card_catchup::note_all(self);
        }
        changed
    }

    /// Carry the switch across a camera rename.
    pub(super) fn rename_switched_off(&self, old: &str, new: &str) {
        let mut s = self.switched_off.lock().unwrap();
        if s.remove(old) {
            s.insert(new.to_string());
            let _ = self.db.ui_put(SCOPE, old, "0");
            let _ = self.db.ui_put(SCOPE, new, "1");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(name: &str) -> CameraConfig {
        toml::from_str(&format!("name = \"{name}\"\nurl = \"rtsp://192.0.2.1/x\"")).unwrap()
    }

    /// A camera that does not record (so switching starts nothing).
    fn add(e: &Engine, name: &str) {
        let h = e.add_test_camera(name);
        h.cfg.write().unwrap().record = false;
        h.running.write().unwrap().record = false;
    }

    #[test]
    fn an_off_camera_neither_records_nor_detects_nor_alerts() {
        let e = Engine::for_test(toml::from_str("").unwrap());
        add(&e, "Porch");
        let c = cam("Porch");
        assert!(e.motion_enabled(&c) && e.alerts_enabled(&c) && e.ai_enabled(&c) && e.effective_camera(&c).record, "on by default");
        assert!(e.set_camera_off("Porch", true, "tester", ""));
        assert!(e.camera_off("Porch"));
        assert!(!e.motion_enabled(&c), "no motion detection");
        assert!(!e.ai_enabled(&c), "no AI");
        assert!(!e.alerts_enabled(&c), "no alerts");
        assert!(!e.effective_camera(&c).record, "no recording");
        // Another camera is not touched.
        let other = cam("Yard");
        assert!(e.motion_enabled(&other) && e.alerts_enabled(&other) && e.effective_camera(&other).record);
        // Switching it off again changes nothing; on again gives back its own settings.
        assert!(!e.set_camera_off("Porch", true, "tester", ""));
        assert!(e.set_camera_off("Porch", false, "tester", ""));
        assert!(e.motion_enabled(&c) && e.alerts_enabled(&c) && e.ai_enabled(&c) && e.effective_camera(&c).record);
    }

    #[test]
    fn off_wins_over_a_profile_and_on_keeps_the_profile() {
        let e = Engine::for_test(
            toml::from_str(
                "[automation]\ndefault_profile = \"Home\"\n[[automation.profiles]]\nname = \"Home\"\n[automation.profiles.cameras.Porch]\nrecord = true\nmotion = true\nalerts = false\n",
            )
            .unwrap(),
        );
        add(&e, "Porch");
        e.apply_profile();
        let c = cam("Porch");
        assert!(e.motion_enabled(&c) && !e.alerts_enabled(&c), "the profile's own overrides");
        e.set_camera_off("Porch", true, "tester", "");
        assert!(!e.motion_enabled(&c) && !e.effective_camera(&c).record, "off wins over the profile's motion and record");
        e.set_camera_off("Porch", false, "tester", "");
        assert!(e.motion_enabled(&c), "on: the profile's motion again");
        assert!(!e.alerts_enabled(&c), "on does not undo the profile's muted alerts");
    }

    fn with_cams(names: &[&str]) -> Arc<Engine> {
        let e = Engine::for_test(toml::from_str("").unwrap());
        for n in names {
            add(&e, n);
        }
        e
    }

    #[test]
    fn a_clip_by_hand_is_refused_while_switched_off() {
        let e = with_cams(&["Porch"]);
        e.set_camera_off("Porch", true, "tester", "");
        assert_eq!(e.manual_clip(0, 20), Err("camera is switched off"));
        assert_eq!(e.camera(0).unwrap().state.read().unwrap().manual_until, 0, "nothing asked of the camera");
        e.set_camera_off("Porch", false, "tester", "");
        assert_eq!(e.manual_clip(0, 20), Ok(()));
        assert!(e.camera(0).unwrap().state.read().unwrap().manual_until > 0);
        assert_eq!(e.manual_clip(7, 20), Err("camera not found"));
    }

    #[test]
    fn a_switch_for_a_camera_no_longer_there_is_ignored() {
        let e = with_cams(&["Porch"]);
        assert!(e.remove_camera(0));
        assert!(!e.set_camera_off("Porch", true, "(mqtt)", ""), "removed just before");
        assert!(!e.camera_off("Porch"));
        assert_eq!(e.db.ui_get(SCOPE, "Porch").unwrap(), None, "nothing saved");
        assert!(!e.set_camera_off("Nowhere", true, "tester", ""));
    }

    #[test]
    fn a_removed_camera_does_not_pass_its_switch_on() {
        let e = with_cams(&["Porch", "Yard"]);
        e.set_camera_off("Porch", true, "tester", "");
        e.set_camera_off("Yard", true, "tester", "");
        // Removed: a new "Porch" starts on, also after a restart.
        e.forget_switched_off("Porch");
        assert!(!e.camera_off("Porch") && e.camera_off("Yard"));
        e.switched_off.lock().unwrap().clear();
        e.load_switched_off();
        assert!(!e.camera_off("Porch") && e.camera_off("Yard"));
        // A config without "Yard" any more (restored, or removed while stopped): forgotten at start.
        e.config.lock().unwrap().cameras.retain(|c| c.name != "Yard");
        e.switched_off.lock().unwrap().clear();
        e.load_switched_off();
        assert!(!e.camera_off("Yard"));
        assert_eq!(e.db.ui_get(SCOPE, "Yard").unwrap().as_deref(), Some("0"), "and its row too");
    }

    #[test]
    fn the_switch_survives_a_restart_and_a_rename() {
        let e = with_cams(&["Porch", "Shed", "Front Porch"]);
        e.set_camera_off("Porch", true, "tester", "from a test");
        e.set_camera_off("Shed", true, "tester", "");
        e.set_camera_off("Shed", false, "tester", "");
        // "Restart": forget, then read what was saved.
        e.switched_off.lock().unwrap().clear();
        e.load_switched_off();
        assert!(e.camera_off("Porch"));
        assert!(!e.camera_off("Shed"), "switched on again before the restart");
        e.rename_switched_off("Porch", "Front Porch");
        e.switched_off.lock().unwrap().clear();
        e.load_switched_off();
        assert!(e.camera_off("Front Porch") && !e.camera_off("Porch"));
        // Written to the audit log, like arming.
        let audit = e.db.audit_rows();
        assert!(audit.iter().any(|a| a.0 == "tester" && a.1 == "camera Porch: switched off" && a.2 == "from a test"), "{audit:?}");
        assert!(audit.iter().any(|a| a.1 == "camera Shed: switched on"));
    }
}
