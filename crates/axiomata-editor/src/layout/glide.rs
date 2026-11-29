//! The cursor's glide (Axiomata-OS `editor/decorations.ts`, `docs/plans/editor-look.md` K8): where the drawn cursor
//! is on its way to a new place, and the smear its tail draws behind it. Pixels, as `f32`; the view calls
//! [`step_cursor`] once per frame and draws what it returns.

/// A point in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    /// From the left.
    pub x: f32,
    /// From the top.
    pub y: f32,
}

/// Where the drawn cursor is (the head) and where its smear ends (the tail): the tail follows the head more slowly,
/// so a glide draws a streak that shrinks into the target as it lands.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CursorMotion {
    /// The head.
    pub head: Point,
    /// The smear's end.
    pub tail: Point,
}

impl CursorMotion {
    /// Resting at `p`: head and tail there.
    #[must_use]
    pub const fn at(p: Point) -> Self {
        Self { head: p, tail: p }
    }
}

/// How one glide runs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionOptions {
    /// Roughly how long the head takes to arrive.
    pub duration_ms: f32,
    /// How much slower the tail follows: 1 keeps it on the head (no smear).
    pub tail_lag: f32,
}

/// How strongly the cursor glides: `Subtle` is short and without a smear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlideStrength {
    /// Short, no smear.
    Subtle,
    /// Longer, with a smear.
    Strong,
}

/// A jump this long (pixels) or longer takes the longest glide.
const FAR_PX: f32 = 700.0;
/// Closer than this (pixels) counts as arrived.
const ARRIVED_PX: f32 = 0.5;

/// How a glide over `distance_px` runs: the farther, the longer — a character's step stays quick, a click across the
/// screen travels visibly — rising steeply at first, then flattening.
#[must_use]
pub fn glide_motion(distance_px: f32, strength: GlideStrength) -> MotionOptions {
    // The shortest glide (a character) and the longest (half a screen and further), and the tail's lag.
    let (min, max, tail_lag) = match strength {
        GlideStrength::Subtle => (70.0, 130.0, 1.0),
        GlideStrength::Strong => (90.0, 380.0, 3.6),
    };
    let t = (distance_px.max(0.0) / FAR_PX).min(1.0);
    MotionOptions {
        duration_ms: min + (max - min) * t.sqrt(),
        tail_lag,
    }
}

/// One frame of the cursor's glide towards `target`: the head and the tail each approach it exponentially — the tail
/// `tail_lag` times slower — taking about `duration_ms` whatever the frame rate. Returns the next state and whether
/// both have arrived.
#[must_use]
pub fn step_cursor(
    motion: CursorMotion,
    target: Point,
    dt_ms: f32,
    options: MotionOptions,
) -> (CursorMotion, bool) {
    let dt = dt_ms.max(0.0);
    let tau = (options.duration_ms / 4.0).max(1.0);
    let approach = |from: Point, lag: f32| {
        let k = 1.0 - (-dt / (tau * lag)).exp();
        Point {
            x: from.x + (target.x - from.x) * k,
            y: from.y + (target.y - from.y) * k,
        }
    };
    let head = approach(motion.head, 1.0);
    let tail = if options.tail_lag <= 1.0 {
        head
    } else {
        approach(motion.tail, options.tail_lag)
    };
    let near = |p: Point| (target.x - p.x).hypot(target.y - p.y) < ARRIVED_PX;
    if near(head) && near(tail) {
        return (CursorMotion::at(target), true);
    }
    (CursorMotion { head, tail }, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRONG: MotionOptions = MotionOptions {
        duration_ms: 100.0,
        tail_lag: 2.4,
    };

    fn pt(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    #[test]
    fn brings_the_head_and_then_the_tail_to_the_target_in_about_the_glides_duration() {
        let target = pt(100.0, 20.0);
        let mut motion = CursorMotion::at(pt(0.0, 0.0));
        let mut done = false;
        let mut elapsed = 0;
        let mut head_at = None;
        while !done && elapsed < 2000 {
            (motion, done) = step_cursor(motion, target, 16.0, STRONG);
            elapsed += 16;
            if head_at.is_none() && (100.0 - motion.head.x).hypot(20.0 - motion.head.y) < 1.0 {
                head_at = Some(elapsed);
            }
        }
        assert!(done);
        assert_eq!(motion, CursorMotion::at(target));
        let head_at = head_at.unwrap();
        assert!(head_at < 300);
        // The tail lands later: that is the smear shrinking into the target.
        assert!(elapsed > head_at);
    }

    #[test]
    fn smears_only_when_the_tail_lags_behind_the_head_on_the_way() {
        let start = CursorMotion::at(pt(0.0, 0.0));
        let (moving, _) = step_cursor(start, pt(500.0, 0.0), 16.0, STRONG);
        assert!(moving.tail.x < moving.head.x);
        let subtle = MotionOptions {
            tail_lag: 1.0,
            ..STRONG
        };
        let (moving, _) = step_cursor(start, pt(500.0, 0.0), 16.0, subtle);
        assert_eq!(moving.tail, moving.head);
    }

    #[test]
    fn does_not_move_backwards_for_a_zero_or_negative_frame_time() {
        let (motion, _) = step_cursor(CursorMotion::at(pt(10.0, 0.0)), pt(20.0, 0.0), -5.0, STRONG);
        assert!((motion.head.x - 10.0).abs() < f32::EPSILON);
    }

    #[test]
    fn takes_longer_the_farther_the_jump_strong_more_than_subtle() {
        assert!(glide_motion(8.0, GlideStrength::Strong).duration_ms < 130.0);
        assert!(
            (glide_motion(900.0, GlideStrength::Strong).duration_ms - 380.0).abs() < f32::EPSILON
        );
        assert!(
            glide_motion(300.0, GlideStrength::Strong).duration_ms
                > glide_motion(300.0, GlideStrength::Subtle).duration_ms
        );
        assert!((glide_motion(300.0, GlideStrength::Subtle).tail_lag - 1.0).abs() < f32::EPSILON);
    }
}
