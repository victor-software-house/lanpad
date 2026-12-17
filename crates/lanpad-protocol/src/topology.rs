//! Virtual display geometry and state machine for edge barriers.

use core::error::Error;
use core::fmt::{self, Display, Formatter};
use core::str::FromStr;

use crate::protocol::EdgePosition;

/// Error returned when parsing an [`Edge`] from text fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidEdge(String);

impl Display for InvalidEdge {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid edge '{}'; expected top, bottom, left, or right",
            self.0
        )
    }
}

impl Error for InvalidEdge {}

/// Display edge shared between the Mac and Windows desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Edge {
    /// Top display edge.
    #[default]
    Top,
    /// Bottom display edge.
    Bottom,
    /// Left display edge.
    Left,
    /// Right display edge.
    Right,
}

impl Edge {
    /// Returns the opposite display edge used for returning focus.
    #[must_use]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }

    /// Returns the canonical lowercase string name for this edge.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

impl Display for Edge {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Edge {
    type Err = InvalidEdge;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let normalized = s.trim().to_ascii_lowercase();
        match normalized.as_str() {
            "top" => Ok(Self::Top),
            "bottom" => Ok(Self::Bottom),
            "left" => Ok(Self::Left),
            "right" => Ok(Self::Right),
            _ => Err(InvalidEdge(normalized)),
        }
    }
}

/// Display bounds in logical points or desktop pixels (`x`, `y` top-left).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Left origin coordinate.
    pub x: f64,
    /// Top origin coordinate.
    pub y: f64,
    /// Rectangle width (`> 0`).
    pub width: f64,
    /// Rectangle height (`> 0`).
    pub height: f64,
}

impl Rect {
    /// Projects `(px, py)` onto `edge` as a normalized [`EdgePosition`] in
    /// `0..=u16::MAX`.
    #[must_use]
    pub fn edge_to_norm(self, edge: Edge, px: f64, py: f64) -> EdgePosition {
        let ratio = match edge {
            Edge::Top | Edge::Bottom => {
                if self.width <= 0.0 {
                    0.5
                } else {
                    ((px - self.x) / self.width).clamp(0.0, 1.0)
                }
            }
            Edge::Left | Edge::Right => {
                if self.height <= 0.0 {
                    0.5
                } else {
                    ((py - self.y) / self.height).clamp(0.0, 1.0)
                }
            }
        };
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "ratio is clamped to [0.0, 1.0], so ratio * u16::MAX fits in EdgePosition"
        )]
        let norm = (ratio * f64::from(u16::MAX)).round() as EdgePosition;
        norm
    }

    /// Maps `edge_pos` along `edge` back to an entry coordinate `(x, y)` inset
    /// by `inset` units so the barrier does not re-trigger at once.
    #[must_use]
    pub fn norm_to_entry_point(self, edge: Edge, edge_pos: EdgePosition, inset: f64) -> (f64, f64) {
        let ratio = f64::from(edge_pos) / f64::from(u16::MAX);
        match edge {
            Edge::Top => (self.x + ratio * self.width, self.y + inset),
            Edge::Bottom => (
                self.x + ratio * self.width,
                (self.y + self.height - inset).max(self.y),
            ),
            Edge::Left => (self.x + inset, self.y + ratio * self.height),
            Edge::Right => (
                (self.x + self.width - inset).max(self.x),
                self.y + ratio * self.height,
            ),
        }
    }
}

/// Settings for an edge crossing barrier between two displays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeBarrierConfig {
    /// Local display edge connected to the remote peer.
    pub shared_edge: Edge,
    /// Accumulated outward push required to cross the barrier.
    pub push_threshold: f64,
    /// Boundary band considered touching the shared edge.
    pub edge_epsilon: f64,
}

impl Default for EdgeBarrierConfig {
    fn default() -> Self {
        Self {
            shared_edge: Edge::Top,
            push_threshold: 20.0,
            edge_epsilon: 1.5,
        }
    }
}

/// Decision returned by [`EdgeBarrier::update`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarrierTrigger {
    /// Keep focus on the current display.
    Stay,
    /// Cross `edge` at normalized coordinate `edge_pos`.
    Cross {
        /// Edge crossed on the current display.
        edge: Edge,
        /// Normalized coordinate along `edge`.
        edge_pos: EdgePosition,
    },
}

/// Accumulates outward push against a display edge while ignoring multi-finger
/// trackpad gestures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeBarrier {
    config: EdgeBarrierConfig,
    accumulated_push: f64,
}

impl EdgeBarrier {
    /// Creates an edge barrier with the given configuration.
    #[must_use]
    pub const fn new(config: EdgeBarrierConfig) -> Self {
        Self {
            config,
            accumulated_push: 0.0,
        }
    }

    /// Returns this barrier's configuration.
    #[must_use]
    pub const fn config(&self) -> EdgeBarrierConfig {
        self.config
    }

    /// Clears any accumulated push distance.
    pub const fn reset(&mut self) {
        self.accumulated_push = 0.0;
    }

    /// Updates the barrier for pointer sample `(px, py)` and delta `(dx, dy)`.
    ///
    /// When `active_fingers` is `Some(count)` with `count != 1`, accumulated
    /// push resets so multi-finger swipes never trigger an edge crossing.
    pub fn update(
        &mut self,
        bounds: Rect,
        px: f64,
        py: f64,
        dx: f64,
        dy: f64,
        active_fingers: Option<usize>,
    ) -> BarrierTrigger {
        if let Some(fingers) = active_fingers
            && fingers != 1
        {
            self.accumulated_push = 0.0;
            return BarrierTrigger::Stay;
        }

        let eps = self.config.edge_epsilon;
        let (at_edge, outward_push) = match self.config.shared_edge {
            Edge::Top => (py <= bounds.y + eps, (-dy).max(0.0)),
            Edge::Bottom => (py >= bounds.y + bounds.height - eps - 1.0, dy.max(0.0)),
            Edge::Left => (px <= bounds.x + eps, (-dx).max(0.0)),
            Edge::Right => (px >= bounds.x + bounds.width - eps - 1.0, dx.max(0.0)),
        };

        if !at_edge {
            self.accumulated_push = 0.0;
            return BarrierTrigger::Stay;
        }

        self.accumulated_push += outward_push;
        if self.accumulated_push >= self.config.push_threshold {
            self.accumulated_push = 0.0;
            return BarrierTrigger::Cross {
                edge: self.config.shared_edge,
                edge_pos: bounds.edge_to_norm(self.config.shared_edge, px, py),
            };
        }

        BarrierTrigger::Stay
    }
}
