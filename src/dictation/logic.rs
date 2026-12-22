//! The dictation logic that needs no microphone and no app bundle: the input level, and the
//! transcript kept across recognition tasks.

use std::time::Duration;

/// Hard limit before Apple's ~60 s per-task recognition cutoff.
const HARD_ROLLOVER: Duration = Duration::from_secs(55);
/// Soft limit after which even a brief pause triggers a fresh task.
const SOFT_ROLLOVER: Duration = Duration::from_secs(40);
/// Brief pause sufficient to roll over once past [`SOFT_ROLLOVER`].
const SOFT_PAUSE: Duration = Duration::from_millis(600);
/// Minimum task age before a natural pause rolls over early.
const MIN_PAUSE_AGE: Duration = Duration::from_secs(10);
/// Natural pause duration that triggers a fresh task after [`MIN_PAUSE_AGE`].
const NATURAL_PAUSE: Duration = Duration::from_secs(2);
/// Maximum trailing/leading words inspected when deduplicating a rollover seam.
const MAX_SEAM_WORDS: usize = 6;

/// Computes a normalized RMS level in `0.0..=1.0` stepping through `samples` by `stride`
/// (1 for deinterleaved mono, channel count for interleaved buffers).
///
/// Non-finite samples are ignored so malformed buffers cannot produce `NaN`.
pub(super) fn level(samples: &[f32], stride: usize) -> f32 {
    if stride == 0 {
        return 0.0;
    }

    let mut sum_sq: f64 = 0.0;
    let mut count: usize = 0;
    for &sample in samples.iter().step_by(stride) {
        if sample.is_finite() {
            let clamped = f64::from(sample.clamp(-1.0, 1.0));
            sum_sq += clamped * clamped;
            count += 1;
        }
    }

    if count == 0 {
        return 0.0;
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "audio buffer frame counts are a few thousand samples, exact in f64"
    )]
    let rms = (sum_sq / count as f64).sqrt();

    #[expect(
        clippy::cast_possible_truncation,
        reason = "rms is clamped to 0.0..=1.0, so f64 -> f32 is lossless in range"
    )]
    (rms.clamp(0.0, 1.0) as f32)
}

/// Tracks multi-task dictation text across recognition rollovers and decides when to start a
/// fresh recognition task.
///
/// Three segments stay distinct so cumulative callbacks from a draining pre-rollover task replace
/// `draining` in place rather than appending onto `committed`:
/// `committed` (fully finalized older tasks) + `draining` (previous task still finishing) +
/// `current` (active task).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Rollover {
    /// Finalized text accumulated from tasks before the draining task.
    committed: String,
    /// Cumulative transcript of the pre-rollover task still draining after `finish()`.
    draining: String,
    /// Latest partial transcript from the active task.
    current: String,
}

impl Rollover {
    /// Returns whether the active recognition task should roll over to a fresh task given how
    /// long the task has been running (`task_age`) and how long speech has been silent or
    /// unchanged (`silence_age`).
    pub(super) fn should_rollover(&self, task_age: Duration, silence_age: Duration) -> bool {
        if task_age >= HARD_ROLLOVER {
            return true;
        }
        if task_age >= SOFT_ROLLOVER && silence_age >= SOFT_PAUSE {
            return true;
        }
        task_age >= MIN_PAUSE_AGE && silence_age >= NATURAL_PAUSE && !self.current.trim().is_empty()
    }

    /// Records a partial transcript from the active task and returns the full session text.
    /// Transient empty/whitespace partials do not wipe an existing active partial.
    pub(super) fn on_partial(&mut self, text: &str) -> String {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            trimmed.clone_into(&mut self.current);
        }
        self.text()
    }

    /// Records a final transcript from the active task, commits it, and returns the full
    /// session text.
    pub(super) fn on_final(&mut self, text: &str) -> String {
        self.fold_draining();

        let final_part = if text.trim().is_empty() {
            self.current.as_str()
        } else {
            text
        };
        self.committed = join_seam(&self.committed, final_part);
        self.current.clear();

        self.committed.clone()
    }

    /// Moves the active task's transcript into `draining` before switching to a fresh task,
    /// folding any prior draining task into `committed`.
    pub(super) fn begin_rollover(&mut self) {
        self.fold_draining();
        std::mem::swap(&mut self.draining, &mut self.current);
    }

    /// Updates the draining pre-rollover task with its latest cumulative transcript without
    /// duplicating earlier words, folding it into `committed` once `is_final` arrives.
    pub(super) fn merge_draining(&mut self, full_draining_text: &str, is_final: bool) -> String {
        let trimmed = full_draining_text.trim();
        if !trimmed.is_empty() {
            trimmed.clone_into(&mut self.draining);
        }

        if is_final {
            self.fold_draining();
        }

        self.text()
    }

    /// Returns the combined text currently held (`committed` + `draining` + `current`).
    pub(super) fn text(&self) -> String {
        let prefix = join_seam(&self.committed, &self.draining);
        join_seam(&prefix, &self.current)
    }

    fn fold_draining(&mut self) {
        if !self.draining.is_empty() {
            self.committed = join_seam(&self.committed, &self.draining);
            self.draining.clear();
        }
    }
}

/// Joins `committed` text from an earlier task with `next` text from a new task, removing
/// duplicated words spoken across the rollover seam.
fn join_seam(committed: &str, next: &str) -> String {
    let committed = committed.trim();
    let next = next.trim();
    if committed.is_empty() {
        return next.to_owned();
    }

    if next.is_empty() {
        return committed.to_owned();
    }

    let mut left: Vec<String> = committed
        .split_whitespace()
        .rev()
        .take(MAX_SEAM_WORDS)
        .map(normalize_word)
        .collect();
    left.reverse();
    let right: Vec<String> = next
        .split_whitespace()
        .take(MAX_SEAM_WORDS)
        .map(normalize_word)
        .collect();

    let overlap = (1..=left.len().min(right.len()))
        .rev()
        .find(|&width| {
            let head = &right[..width];
            left.ends_with(head) && head.iter().all(|word| !word.is_empty())
        })
        .unwrap_or(0);

    // Past the `overlap` words `next` starts with.
    let mut rest = next;
    for _ in 0..overlap {
        rest = rest
            .split_once(char::is_whitespace)
            .map_or("", |(_, after)| after.trim_start());
    }

    if rest.is_empty() {
        committed.to_owned()
    } else {
        format!("{committed} {rest}")
    }
}

/// Normalizes a single whitespace-delimited token for seam comparison: strips surrounding
/// non-alphanumeric punctuation (including Unicode smart quotes/dashes) and lowercases.
fn normalize_word(word: &str) -> String {
    word.trim_matches(|ch: char| !ch.is_alphanumeric())
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_reports_silence_full_scale_and_ignores_non_finite() {
        assert_eq!(level(&[], 1), 0.0);
        assert_eq!(level(&[0.0; 256], 1), 0.0);
        assert!((level(&[1.0; 256], 1) - 1.0).abs() < 1e-6);
        assert!((level(&[-1.0; 256], 1) - 1.0).abs() < 1e-6);
        assert!((level(&[0.5; 64], 1) - 0.5).abs() < 1e-6);

        // Out-of-range and non-finite samples never produce NaN or exceed 1.0.
        assert_eq!(level(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY], 1), 0.0);
        assert!((level(&[f32::NAN, 2.0, -2.0], 1) - 1.0).abs() < 1e-6);

        // Strided (interleaved stereo) reads only channel 0.
        assert!((level(&[0.5, 0.0, 0.5, 0.0], 2) - 0.5).abs() < 1e-6);
        assert_eq!(level(&[1.0, 1.0], 0), 0.0);
    }

    #[test]
    fn rollover_triggers_on_a_pause_or_the_sixty_second_limit() {
        let mut rollover = Rollover::default();
        // Too early for a natural pause.
        assert!(!rollover.should_rollover(Duration::from_secs(5), Duration::from_secs(3)));

        // Natural pause with no spoken text yet does not churn tasks.
        assert!(!rollover.should_rollover(Duration::from_secs(15), Duration::from_secs(3)));

        // Natural pause after spoken text rolls over.
        rollover.on_partial("check the lock");

        // Transient empty partial does not erase the live transcript.
        assert_eq!(rollover.on_partial("   "), "check the lock");
        assert!(rollover.should_rollover(Duration::from_secs(15), Duration::from_secs(2)));
        assert!(!rollover.should_rollover(Duration::from_secs(15), Duration::from_secs(1)));

        // Soft limit + brief pause rolls over.
        assert!(rollover.should_rollover(Duration::from_secs(40), Duration::from_millis(600)));
        assert!(!rollover.should_rollover(Duration::from_secs(40), Duration::from_millis(200)));

        // Hard limit rolls over even during continuous speech.
        assert!(rollover.should_rollover(Duration::from_secs(55), Duration::ZERO));
    }

    #[test]
    fn rollover_seam_deduplicates_words_spoken_across_tasks() {
        assert_eq!(
            join_seam("check the lock", "the lock before returning"),
            "check the lock before returning"
        );

        // Case and trailing punctuation across the seam.
        assert_eq!(
            join_seam("Hello, world.", "world next sentence"),
            "Hello, world. next sentence"
        );

        // Standalone punctuation tokens must not match each other as empty words.
        assert_eq!(join_seam("one -", ", two"), "one - , two");

        // Unicode smart punctuation and case across the seam.
        assert_eq!(join_seam("“Café”", "café au lait"), "“Café” au lait");

        // Disjoint tasks join with a single space.
        assert_eq!(
            join_seam("first part", "second part"),
            "first part second part"
        );

        // Complete duplicate suffix adds nothing.
        assert_eq!(join_seam("already said", "said"), "already said");

        // Empty sides.
        assert_eq!(join_seam("", "only new"), "only new");
        assert_eq!(join_seam("only old", ""), "only old");

        // Full multi-task lifecycle through Rollover.
        let mut rollover = Rollover::default();
        assert_eq!(rollover.on_partial("check the"), "check the");
        assert_eq!(rollover.on_partial("check the lock"), "check the lock");
        rollover.begin_rollover();
        assert_eq!(
            rollover.on_partial("the lock before returning"),
            "check the lock before returning"
        );
        assert_eq!(
            rollover.on_final("the lock before returning it"),
            "check the lock before returning it"
        );
        assert_eq!(rollover.text(), "check the lock before returning it");
    }

    #[test]
    fn a_rollover_commits_the_partial_and_draining_never_duplicates_long_transcripts() {
        let mut rollover = Rollover::default();
        rollover.begin_rollover();
        assert_eq!(rollover.text(), "", "nothing to commit");
        rollover.on_partial("one two three four five six seven eight nine ten check the lock");
        rollover.begin_rollover();
        assert_eq!(
            rollover.text(),
            "one two three four five six seven eight nine ten check the lock"
        );

        // Draining task sends a late partial and then its final cumulative transcript (all
        // words from task 1 plus trailing words) while task 2 is already hearing speech.
        rollover.on_partial("before returning to caller");
        assert_eq!(
            rollover.merge_draining(
                "one two three four five six seven eight nine ten check the lock now",
                false
            ),
            "one two three four five six seven eight nine ten check the lock now before returning to caller"
        );
        assert_eq!(
            rollover.merge_draining(
                "one two three four five six seven eight nine ten check the lock now please",
                true
            ),
            "one two three four five six seven eight nine ten check the lock now please before returning to caller"
        );
        assert_eq!(
            rollover.on_final("please before returning to caller"),
            "one two three four five six seven eight nine ten check the lock now please before returning to caller"
        );
    }
}
