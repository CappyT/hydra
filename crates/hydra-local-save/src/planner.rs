//! What to do with the saves of a game before a launch, and which backups to
//! delete. Pure decisions: they are what keeps progress from being overwritten.

use std::cmp::Reverse;

use crate::artifact::Artifact;
use crate::scan::Report;

pub const DEFAULT_BACKUPS_TO_KEEP: usize = 10;

#[derive(Debug, Clone, PartialEq)]
pub enum Plan<'a> {
    Nothing,
    /// Local saves can be newer: take this backup as the marker, restore nothing.
    AdoptBaseline(&'a Artifact),
    Restore(&'a Artifact),
    /// This device has unsynced play and another device has this newer backup.
    Conflict(&'a Artifact),
}

/// The first of the newest backups.
fn newest<'a>(artifacts: impl Iterator<Item = &'a Artifact>) -> Option<&'a Artifact> {
    artifacts.min_by_key(|artifact| Reverse(Artifact::millis(&artifact.created_at)))
}

/// Backups that can be the newest state of a game. A safety backup holds the
/// state of one device from before a conflict restore: on another device it
/// would win by date and overwrite newer progress. Old ones have no mark and
/// count.
fn candidates(artifacts: &[Artifact]) -> impl Iterator<Item = &Artifact> {
    artifacts
        .iter()
        .filter(|artifact| !artifact.conflict_safety)
}

/// `marker` is the date of the backup that this device is in sync with, and
/// `unsynced` is set when it has play that no backup holds. `has_local_saves`
/// matters only without a marker: `Some(false)` must come from a completed scan
/// that found no file, and `None` means that nobody knows.
pub fn decide<'a>(
    marker: Option<&str>,
    artifacts: &'a [Artifact],
    our_device: &str,
    unsynced: bool,
    has_local_saves: Option<bool>,
) -> Plan<'a> {
    let Some(latest) = newest(candidates(artifacts)) else {
        return Plan::Nothing;
    };
    let Some(marker) = marker.filter(|marker| !marker.is_empty()) else {
        return match has_local_saves {
            Some(false) => Plan::Restore(latest),
            _ => Plan::AdoptBaseline(latest),
        };
    };
    if Artifact::millis(&latest.created_at) <= Artifact::millis(marker) {
        // in sync, or this device is ahead after a crash
        Plan::Nothing
    } else if latest.device_id == our_device || !unsynced {
        Plan::Restore(latest)
    } else {
        Plan::Conflict(latest)
    }
}

/// The value of the game, then the global one, then the default. A value below
/// one is a mistake that would delete every backup, so the default replaces it.
pub fn backups_to_keep(game: Option<i64>, global: Option<i64>) -> usize {
    game.or(global)
        .and_then(|keep| usize::try_from(keep).ok())
        .filter(|keep| *keep > 0)
        .unwrap_or(DEFAULT_BACKUPS_TO_KEEP)
}

/// The backups to delete: all but the protected ones and the newest `keep` of
/// the others.
pub fn to_prune(artifacts: &[Artifact], keep: usize) -> Vec<&Artifact> {
    let mut unprotected: Vec<&Artifact> = artifacts
        .iter()
        .filter(|artifact| !artifact.is_frozen)
        .collect();
    unprotected.sort_by_key(|artifact| Reverse(Artifact::millis(&artifact.created_at)));
    unprotected.into_iter().skip(keep).collect()
}

/// The later of two dates, in its own form.
pub fn later<'a>(a: &'a str, b: &'a str) -> &'a str {
    match Artifact::millis(b) > Artifact::millis(a) {
        true => b,
        false => a,
    }
}

/// The newest backup of another device that `uploaded` would silently replace:
/// newer than `marker`, the one from before the upload. Without a marker this
/// device never synced, so each foreign backup counts.
pub fn superseded<'a>(
    marker: Option<&str>,
    artifacts: &'a [Artifact],
    our_device: &str,
    uploaded: &str,
) -> Option<&'a Artifact> {
    let marker = marker
        .filter(|marker| !marker.is_empty())
        .map_or(i64::MIN, Artifact::millis);
    newest(candidates(artifacts).filter(|artifact| {
        artifact.id != uploaded
            && !artifact.device_id.is_empty()
            && artifact.device_id != our_device
            && Artifact::millis(&artifact.created_at) > marker
    }))
}

/// `false` only when the scan proves that there is no save file. ludusavi leaves
/// out a game without files. That counts only for a Wine game, where the scan
/// reads the prefix that a restore writes.
pub fn has_local_saves(report: &Report, object_id: &str, wine: bool) -> bool {
    match report.games.get(object_id) {
        None => !(wine && report.overall.total_games == Some(0)),
        Some(game) => game.files.as_ref().is_none_or(|files| !files.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "this-device";
    const OTHER: &str = "other-device";

    fn artifact(id: &str, created_at: &str, is_frozen: bool, device_id: &str) -> Artifact {
        Artifact {
            id: id.into(),
            created_at: created_at.into(),
            is_frozen,
            device_id: device_id.into(),
            ..Artifact::default()
        }
    }

    fn own(id: &str, created_at: &str) -> Artifact {
        artifact(id, created_at, false, OURS)
    }

    fn two() -> [Artifact; 2] {
        [
            own("a", "2026-07-01T10:00:00.000Z"),
            own("b", "2026-07-05T10:00:00.000Z"),
        ]
    }

    // decideLaunchSync

    #[test]
    fn does_nothing_without_backups() {
        assert_eq!(decide(None, &[], OURS, false, None), Plan::Nothing);
    }

    #[test]
    fn adopts_the_latest_as_baseline_without_a_marker() {
        let all = two();
        let plan = decide(None, &all, OURS, false, None);
        assert_eq!(plan, Plan::AdoptBaseline(&all[1]));
        assert_eq!(decide(Some(""), &all, OURS, false, None), plan);
    }

    #[test]
    fn restores_the_latest_on_a_fresh_device_without_local_saves() {
        let all = two();
        let plan = decide(None, &all, OURS, false, Some(false));
        assert_eq!(plan, Plan::Restore(&all[1]));
    }

    #[test]
    fn adopts_the_baseline_when_local_saves_exist() {
        let all = two();
        let plan = decide(None, &all, OURS, false, Some(true));
        assert_eq!(plan, Plan::AdoptBaseline(&all[1]));
    }

    #[test]
    fn adopts_the_baseline_when_local_saves_are_unknown() {
        let all = [own("b", "2026-07-05T10:00:00.000Z")];
        let plan = decide(None, &all, OURS, false, None);
        assert_eq!(plan, Plan::AdoptBaseline(&all[0]));
    }

    #[test]
    fn does_nothing_without_backups_whatever_the_local_saves() {
        for local in [Some(false), Some(true), None] {
            assert_eq!(decide(None, &[], OURS, false, local), Plan::Nothing);
        }
    }

    #[test]
    fn restores_a_backup_newer_than_the_marker() {
        let all = [
            own("old", "2026-07-01T10:00:00.000Z"),
            own("new", "2026-07-06T12:00:00.000Z"),
        ];
        let plan = decide(Some("2026-07-01T10:00:00.000Z"), &all, OURS, false, None);
        assert_eq!(plan, Plan::Restore(&all[1]));
    }

    #[test]
    fn skips_when_in_sync() {
        let all = [own("new", "2026-07-06T12:00:00.000Z")];
        let plan = decide(Some("2026-07-06T12:00:00.000Z"), &all, OURS, false, None);
        assert_eq!(plan, Plan::Nothing);
    }

    #[test]
    fn skips_a_backup_older_than_the_marker() {
        let all = [own("old", "2026-07-06T12:00:00.000Z")];
        let plan = decide(Some("2026-07-10T00:00:00.000Z"), &all, OURS, false, None);
        assert_eq!(plan, Plan::Nothing);
    }

    #[test]
    fn compares_time_and_not_text() {
        // 2026-07-09T20:00Z, older than the marker
        let all = [own("z", "2026-07-10T01:00:00.000+05:00")];
        let plan = decide(Some("2026-07-09T23:00:00.000Z"), &all, OURS, false, None);
        assert_eq!(plan, Plan::Nothing);
    }

    #[test]
    fn restores_an_own_newer_backup_with_unsynced_play() {
        let all = [own("mine", "2026-07-06T12:00:00.000Z")];
        let plan = decide(Some("2026-07-01T10:00:00.000Z"), &all, OURS, true, None);
        assert_eq!(plan, Plan::Restore(&all[0]));
    }

    #[test]
    fn restores_a_foreign_newer_backup_without_unsynced_play() {
        let all = [artifact("theirs", "2026-07-06T12:00:00.000Z", false, OTHER)];
        let plan = decide(Some("2026-07-01T10:00:00.000Z"), &all, OURS, false, None);
        assert_eq!(plan, Plan::Restore(&all[0]));
    }

    #[test]
    fn a_foreign_newer_backup_with_unsynced_play_is_a_conflict() {
        let all = [artifact("theirs", "2026-07-06T12:00:00.000Z", false, OTHER)];
        let plan = decide(Some("2026-07-01T10:00:00.000Z"), &all, OURS, true, None);
        assert_eq!(plan, Plan::Conflict(&all[0]));
    }

    // resolveBackupsToKeep

    #[test]
    fn keep_prefers_the_game() {
        assert_eq!(backups_to_keep(Some(3), Some(20)), 3);
    }

    #[test]
    fn keep_uses_the_global_value_next() {
        assert_eq!(backups_to_keep(None, Some(20)), 20);
    }

    #[test]
    fn keep_uses_the_default_last() {
        assert_eq!(backups_to_keep(None, None), DEFAULT_BACKUPS_TO_KEEP);
    }

    #[test]
    fn keep_rejects_values_that_would_delete_everything() {
        assert_eq!(backups_to_keep(Some(0), None), DEFAULT_BACKUPS_TO_KEEP);
        assert_eq!(backups_to_keep(Some(-5), None), DEFAULT_BACKUPS_TO_KEEP);
    }

    // selectArtifactsToPrune

    fn pruned(artifacts: &[Artifact], keep: usize) -> Vec<&str> {
        let mut ids: Vec<&str> = to_prune(artifacts, keep)
            .iter()
            .map(|artifact| artifact.id.as_str())
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn prunes_all_but_the_newest() {
        let all = [
            own("a", "2026-07-01T00:00:00.000Z"),
            own("b", "2026-07-02T00:00:00.000Z"),
            own("c", "2026-07-03T00:00:00.000Z"),
            own("d", "2026-07-04T00:00:00.000Z"),
        ];
        assert_eq!(pruned(&all, 2), ["a", "b"]);
    }

    #[test]
    fn never_prunes_a_protected_backup() {
        let all = [
            artifact("frozen-old", "2026-07-01T00:00:00.000Z", true, OURS),
            own("n1", "2026-07-02T00:00:00.000Z"),
            own("n2", "2026-07-03T00:00:00.000Z"),
            own("n3", "2026-07-04T00:00:00.000Z"),
        ];
        assert_eq!(pruned(&all, 1), ["n1", "n2"]);
    }

    #[test]
    fn prunes_nothing_within_the_count() {
        assert_eq!(pruned(&two(), 5), [""; 0]);
    }

    #[test]
    fn never_prunes_a_conflict_backup_under_many_newer_ones() {
        let all = [
            artifact("conflict-safety", "2026-07-01T00:00:00.000Z", true, OURS),
            own("n1", "2026-07-02T00:00:00.000Z"),
            own("n2", "2026-07-03T00:00:00.000Z"),
            own("n3", "2026-07-04T00:00:00.000Z"),
            own("n4", "2026-07-05T00:00:00.000Z"),
        ];
        assert_eq!(pruned(&all, 1), ["n1", "n2", "n3"]);
    }

    #[test]
    fn prunes_nothing_when_all_are_protected() {
        let all = [
            artifact("f1", "2026-07-01T00:00:00.000Z", true, OURS),
            artifact("f2", "2026-07-02T00:00:00.000Z", true, OURS),
        ];
        assert_eq!(pruned(&all, 1), [""; 0]);
    }

    // keep-both conflict marker

    #[test]
    fn the_marker_after_a_conflict_covers_the_safety_backup() {
        let a1 = own("a1", "2026-10-01T10:00:00.000Z");
        let b2 = artifact("b2", "2026-10-01T12:00:00.000Z", false, OTHER);
        let all = [a1.clone(), b2.clone()];
        let first = decide(Some(&a1.created_at), &all, OURS, true, None);
        assert_eq!(first, Plan::Conflict(&b2));

        let c3 = artifact("c3", "2026-10-01T13:00:00.000Z", true, OURS);
        let marker = later(&b2.created_at, &c3.created_at);
        assert_eq!(marker, c3.created_at);
        let all = [a1, b2.clone(), c3.clone()];
        assert_eq!(decide(Some(marker), &all, OURS, true, None), Plan::Nothing);
    }

    #[test]
    fn another_device_never_restores_the_safety_backup() {
        let (device_a, device_b) = ("device-a", "device-b");
        let a1 = artifact("a1", "2026-10-01T10:00:00.000Z", false, device_a);
        let b2 = artifact("b2", "2026-10-01T12:00:00.000Z", false, device_b);
        let all = [a1.clone(), b2.clone()];
        let on_a = decide(Some(&a1.created_at), &all, device_a, true, None);
        assert_eq!(on_a, Plan::Conflict(&b2));

        let c3 = Artifact {
            conflict_safety: true,
            ..artifact("c3", "2026-10-01T13:00:00.000Z", true, device_a)
        };
        let mut all = vec![a1, b2.clone(), c3];
        let on_b = decide(Some(&b2.created_at), &all, device_b, false, None);
        assert_eq!(on_b, Plan::Nothing);
        let fresh = decide(None, &all, "device-c", false, Some(false));
        assert_eq!(fresh, Plan::Restore(&b2));

        all.push(artifact("b4", "2026-10-01T15:00:00.000Z", false, device_b));
        assert_eq!(superseded(Some(&b2.created_at), &all, device_b, "b4"), None);
    }

    #[test]
    fn an_old_safety_backup_without_the_mark_counts() {
        let b2 = artifact("b2", "2026-10-01T12:00:00.000Z", false, "device-b");
        let c3 = artifact("c3", "2026-10-01T13:00:00.000Z", true, "device-a");
        let all = [b2.clone(), c3.clone()];
        let plan = decide(Some(&b2.created_at), &all, "device-b", false, None);
        assert_eq!(plan, Plan::Restore(&c3));
    }

    #[test]
    fn later_compares_time() {
        assert_eq!(
            later("2026-10-01T12:00:00.000Z", "2026-10-01T11:00:00Z"),
            "2026-10-01T12:00:00.000Z"
        );
        assert_eq!(
            later("2026-10-01T09:00:00.000Z", "2026-10-01T10:00:00Z"),
            "2026-10-01T10:00:00Z"
        );
    }

    // findSupersededRemoteBackup

    fn superseded_id(marker: Option<&str>, others: &[Artifact]) -> Option<String> {
        let mut all = others.to_vec();
        all.push(own("ours", "2026-10-02T20:00:00.000Z"));
        superseded(marker, &all, OURS, "ours").map(|artifact| artifact.id.clone())
    }

    #[test]
    fn finds_a_foreign_backup_from_during_the_session() {
        let others = [
            own("old", "2026-10-02T10:00:00.000Z"),
            artifact("r1", "2026-10-02T18:00:00.000Z", false, OTHER),
        ];
        let found = superseded_id(Some("2026-10-02T10:00:00.000Z"), &others);
        assert_eq!(found.as_deref(), Some("r1"));
    }

    #[test]
    fn finds_the_newest_of_several_foreign_backups() {
        let others = [
            artifact("r1", "2026-10-02T12:00:00.000Z", false, OTHER),
            artifact("r2", "2026-10-02T15:00:00.000Z", false, "third-device"),
        ];
        let found = superseded_id(Some("2026-10-02T10:00:00.000Z"), &others);
        assert_eq!(found.as_deref(), Some("r2"));
    }

    #[test]
    fn ignores_foreign_backups_already_synced() {
        let others = [artifact("r1", "2026-10-02T12:00:00.000Z", false, OTHER)];
        let found = superseded_id(Some("2026-10-02T12:00:00.000Z"), &others);
        assert_eq!(found, None);
    }

    #[test]
    fn ignores_own_and_old_backups() {
        let others = [
            own("own", "2026-10-02T15:00:00.000Z"),
            artifact("legacy", "2026-10-02T16:00:00.000Z", false, ""),
        ];
        let found = superseded_id(Some("2026-10-02T10:00:00.000Z"), &others);
        assert_eq!(found, None);
    }

    #[test]
    fn without_a_marker_each_foreign_backup_counts() {
        let others = [artifact("r1", "2026-10-01T12:00:00.000Z", false, OTHER)];
        assert_eq!(superseded_id(None, &others).as_deref(), Some("r1"));
    }

    // previewHasLocalSaves

    fn local(report: &str, wine: bool) -> bool {
        has_local_saves(&serde_json::from_str(report).unwrap(), "123", wine)
    }

    const EMPTY: &str = r#"{"overall":{"totalGames":0},"games":{}}"#;

    #[test]
    fn an_absent_game_in_an_empty_report_has_no_saves_for_wine() {
        assert!(!local(EMPTY, true));
    }

    #[test]
    fn an_absent_game_is_unknown_without_wine() {
        assert!(local(EMPTY, false));
    }

    #[test]
    fn an_absent_game_is_unknown_when_others_were_counted() {
        assert!(local(r#"{"overall":{"totalGames":1},"games":{}}"#, true));
    }

    #[test]
    fn missing_totals_are_unknown() {
        assert!(local(r#"{"games":{}}"#, true));
        assert!(local("{}", true));
    }

    #[test]
    fn counts_the_files_that_ludusavi_found() {
        let report =
            |game: &str| format!(r#"{{"overall":{{"totalGames":1}},"games":{{"123":{game}}}}}"#);
        assert!(local(&report(r#"{"files":{"/save.dat":{}}}"#), false));
        assert!(!local(&report(r#"{"files":{}}"#), true));
        assert!(local(&report("{}"), true));
    }
}
