//! Z-layered hit-testing with modal backdrop occlusion barriers.
//!
//! Hover highlights and pointer clicks both hit-test against the rectangles a frame actually drew.
//! Without a modal barrier, opening a dialog leaves every background row, sidebar entry, tab and
//! footer hint still registered underneath it: moving the pointer outside the dialog box lights up
//! rows behind the scrim, and clicking beside the dialog fires a background control instead of
//! dismissing the modal.
//!
//! [`HitMap`] enforces occlusion at the library level via [`BackdropBarrier`]. When any modal is
//! open at z-level `Z`, the map's [`z_floor`](HitMap::z_floor) rises to the highest open modal's
//! `Z`:
//!
//! - Every zone with `z < Z` is strictly invisible to both [`hover`](HitMap::hover) and
//!   [`click`](HitMap::click), regardless of where the pointer sits on screen or what order zones
//!   were registered in.
//! - Hovering anywhere outside the modal's own controls returns `None` — no background bleed-through
//!   and no tint on the modal's empty interior.
//! - Clicking inside the modal's body (not on a modal control) returns [`HitOutcome::ModalBody`],
//!   absorbing the click without dismissing the modal.
//! - Clicking anywhere outside the modal returns [`HitOutcome::Dismiss`], routing cleanly to the
//!   topmost modal's dismiss action instead of hitting controls behind it.
//!
//! Pair with [`Overlay::draw_modal`](crate::overlay::Overlay::draw_modal) so drawing a modal and
//! installing its backdrop barrier happen in one operation.
//!
//! ```
//! use ratatui::layout::Rect;
//! use tuilith::hit::{HitMap, HitOutcome, Z_BASE, Z_MODAL};
//!
//! #[derive(Debug, Clone, Copy, PartialEq, Eq)]
//! enum Action {
//!     SelectRow(usize),
//!     Confirm,
//!     CloseModal,
//! }
//!
//! let mut hits = HitMap::new();
//! hits.push(Rect::new(0, 1, 20, 1), Z_BASE, Action::SelectRow(0));
//! hits.push_modal(Z_MODAL, Rect::new(10, 4, 30, 8), Action::CloseModal);
//! hits.push(Rect::new(12, 9, 10, 1), Z_MODAL, Action::Confirm);
//!
//! // Pointer sits directly on the background row outside the modal:
//! assert_eq!(hits.hover(5, 1), None);
//! assert_eq!(hits.click(5, 1), HitOutcome::Dismiss(&Action::CloseModal));
//!
//! // Pointer sits on the modal's own button:
//! assert_eq!(hits.hover_target(14, 9), Some(&Action::Confirm));
//! assert_eq!(hits.click_target(14, 9), Some(&Action::Confirm));
//! ```

use ratatui::layout::Rect;

crate::provenance! {
    component: "hit",
    about: "Z-layered hit-testing with modal backdrop occlusion barriers so open overlays never leak hover or clicks underneath",
    origin: crate::Origin::Here,
    lineage: crate::Lineage::Original,
    since: "0.1",
}

/// Conventional z-level for ordinary page content: rows, sidebars, lists, cards.
pub const Z_BASE: u16 = 0;

/// Conventional z-level for shell chrome: headers, tab strips, footers, status banners.
pub const Z_CHROME: u16 = 10;

/// Conventional z-level for non-modal floating surfaces: tooltips, inline popovers, dropdowns.
pub const Z_POPOVER: u16 = 50;

/// Conventional z-level for modal overlays and command palettes.
pub const Z_MODAL: u16 = 100;

/// Conventional z-level for toasts and notifications that remain interactive above a modal.
pub const Z_TOAST: u16 = 200;

/// Whether `(column, row)` lies inside a non-empty `rect`.
///
/// Right and bottom edges are exclusive, using saturating bounds via [`Rect::right`] and
/// [`Rect::bottom`].
#[must_use]
pub const fn rect_contains(rect: Rect, column: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && column >= rect.x
        && column < rect.right()
        && row >= rect.y
        && row < rect.bottom()
}

/// A clickable (and optionally hoverable) rectangle registered at a z-level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitZone<T> {
    /// The exact rectangle painted for this control.
    pub rect: Rect,
    /// Layer ordering. Higher values sit in front; ties break in favour of later registration.
    pub z: u16,
    /// Whether pointing at this zone should produce a hover hit.
    pub hoverable: bool,
    /// Caller-defined action or identifier for this zone.
    pub target: T,
}

impl<T> HitZone<T> {
    /// A hoverable, clickable zone at z-level `z`.
    #[must_use]
    pub const fn new(rect: Rect, z: u16, target: T) -> Self {
        Self {
            rect,
            z,
            hoverable: true,
            target,
        }
    }

    /// A clickable zone that does not paint a hover highlight (for example, an absorbing surface).
    #[must_use]
    pub const fn non_hoverable(rect: Rect, z: u16, target: T) -> Self {
        Self {
            rect,
            z,
            hoverable: false,
            target,
        }
    }

    /// Whether `(column, row)` falls within this zone's rectangle.
    #[must_use]
    pub const fn contains(&self, column: u16, row: u16) -> bool {
        rect_contains(self.rect, column, row)
    }
}

/// A full-screen occlusion barrier installed by an open modal or overlay at z-level `z`.
///
/// Every [`HitZone`] with `zone.z < barrier.z` is suppressed for both hover and click queries.
/// Clicks inside `modal_rect` that miss any modal control are absorbed as [`HitOutcome::ModalBody`],
/// and clicks outside `modal_rect` route to `dismiss` as [`HitOutcome::Dismiss`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackdropBarrier<T> {
    /// The modal's z-level. Zones strictly below this value are occluded.
    pub z: u16,
    /// The modal's own outer rectangle. Clicks here do not dismiss the modal.
    pub modal_rect: Rect,
    /// Action returned when the user clicks outside `modal_rect`.
    pub dismiss: T,
}

impl<T> BackdropBarrier<T> {
    /// Create a modal backdrop barrier at z-level `z`.
    #[must_use]
    pub const fn new(z: u16, modal_rect: Rect, dismiss: T) -> Self {
        Self {
            z,
            modal_rect,
            dismiss,
        }
    }

    /// Whether a zone at z-level `zone_z` is occluded by this barrier.
    #[must_use]
    pub const fn occludes(&self, zone_z: u16) -> bool {
        zone_z < self.z
    }

    /// Whether `(column, row)` lies inside the modal's own box.
    #[must_use]
    pub const fn contains_body(&self, column: u16, row: u16) -> bool {
        rect_contains(self.modal_rect, column, row)
    }
}

/// The result of hit-testing a click against a [`HitMap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitOutcome<'a, T> {
    /// The pointer hit a visible, non-occluded zone at `z >= z_floor`.
    Zone(&'a HitZone<T>),
    /// The pointer landed on the open modal's empty body (inside `modal_rect`, not on a control).
    ///
    /// Absorbs the click so it neither dismisses the modal nor leaks to anything underneath.
    ModalBody,
    /// The pointer landed outside the topmost open modal; routes to its dismiss action.
    Dismiss(&'a T),
    /// No modal is open and no zone covers the pointer.
    Miss,
}

impl<'a, T> HitOutcome<'a, T> {
    /// The action to dispatch for this click, if any: the hit zone's target or the modal's dismiss
    /// action.
    #[must_use]
    pub const fn target(&self) -> Option<&'a T> {
        match self {
            Self::Zone(zone) => Some(&zone.target),
            Self::Dismiss(action) => Some(action),
            Self::ModalBody | Self::Miss => None,
        }
    }

    /// The matched [`HitZone`], when the click landed on a control.
    #[must_use]
    pub const fn zone(&self) -> Option<&'a HitZone<T>> {
        match self {
            Self::Zone(zone) => Some(zone),
            Self::ModalBody | Self::Dismiss(_) | Self::Miss => None,
        }
    }

    /// The dismiss action, when the click landed on a modal's backdrop.
    #[must_use]
    pub const fn dismiss_target(&self) -> Option<&'a T> {
        match self {
            Self::Dismiss(action) => Some(action),
            Self::Zone(_) | Self::ModalBody | Self::Miss => None,
        }
    }

    /// Whether this click landed outside an open modal and requested dismissal.
    #[must_use]
    pub const fn is_dismiss(&self) -> bool {
        matches!(self, Self::Dismiss(_))
    }

    /// Whether this click was absorbed by an open modal's body.
    #[must_use]
    pub const fn is_modal_body(&self) -> bool {
        matches!(self, Self::ModalBody)
    }

    /// Whether nothing matched and no modal was open.
    #[must_use]
    pub const fn is_miss(&self) -> bool {
        matches!(self, Self::Miss)
    }
}

/// Per-frame hit-test registry with z-ordering and modal backdrop occlusion.
///
/// Populate while rendering a frame (clearing at frame start via [`HitMap::clear`] to reuse buffer
/// capacity) and query on mouse motion ([`HitMap::hover`]) and clicks ([`HitMap::click`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitMap<T> {
    zones: Vec<HitZone<T>>,
    barriers: Vec<BackdropBarrier<T>>,
}

impl<T> Default for HitMap<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> HitMap<T> {
    /// An empty hit map with no zones and no active modal barriers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            zones: Vec::new(),
            barriers: Vec::new(),
        }
    }

    /// Clear all registered zones and barriers for the next frame, keeping allocated capacity.
    pub fn clear(&mut self) {
        self.zones.clear();
        self.barriers.clear();
    }

    /// Whether neither zones nor barriers have been registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty() && self.barriers.is_empty()
    }

    /// Register a hoverable, clickable zone at z-level `z`.
    pub fn push(&mut self, rect: Rect, z: u16, target: T) {
        self.zones.push(HitZone::new(rect, z, target));
    }

    /// Register a clickable zone that does not highlight on hover.
    pub fn push_non_hoverable(&mut self, rect: Rect, z: u16, target: T) {
        self.zones.push(HitZone::non_hoverable(rect, z, target));
    }

    /// Register a custom [`HitZone`].
    pub fn push_zone(&mut self, zone: HitZone<T>) {
        self.zones.push(zone);
    }

    /// Register a modal/overlay [`BackdropBarrier`].
    pub fn push_barrier(&mut self, barrier: BackdropBarrier<T>) {
        self.barriers.push(barrier);
    }

    /// Shorthand for installing a modal backdrop barrier at z-level `z`.
    pub fn push_modal(&mut self, z: u16, modal_rect: Rect, dismiss: T) {
        self.barriers
            .push(BackdropBarrier::new(z, modal_rect, dismiss));
    }

    /// All registered zones (including those currently occluded by an active barrier).
    #[must_use]
    pub fn zones(&self) -> &[HitZone<T>] {
        &self.zones
    }

    /// All registered modal barriers.
    #[must_use]
    pub fn barriers(&self) -> &[BackdropBarrier<T>] {
        &self.barriers
    }

    /// Whether at least one modal backdrop barrier is active.
    #[must_use]
    pub fn has_modal(&self) -> bool {
        !self.barriers.is_empty()
    }

    /// The topmost active modal barrier (highest `z`, latest registered on tie).
    #[must_use]
    pub fn active_barrier(&self) -> Option<&BackdropBarrier<T>> {
        // `Iterator::max_by_key` returns the last element on ties, matching painter's order.
        self.barriers.iter().max_by_key(|barrier| barrier.z)
    }

    /// The active minimum z-level: the topmost open modal's `z`, or `0` when no modal is open.
    ///
    /// Zones strictly below this floor are occluded to both hover and clicks.
    #[must_use]
    pub fn z_floor(&self) -> u16 {
        self.active_barrier().map_or(0, |barrier| barrier.z)
    }

    /// The topmost non-occluded zone at `(column, row)`, ignoring hoverability.
    ///
    /// Among zones with `zone.z >= self.z_floor()` containing `(column, row)`, the highest `z`
    /// wins, breaking ties in favour of the most recently registered zone (painter's order).
    #[must_use]
    pub fn topmost_zone(&self, column: u16, row: u16) -> Option<&HitZone<T>> {
        let floor = self.z_floor();
        self.zones
            .iter()
            .filter(|zone| zone.z >= floor && zone.contains(column, row))
            .max_by_key(|zone| zone.z)
    }

    /// Which zone should receive a hover highlight at `(column, row)`.
    ///
    /// Returns `None` whenever:
    /// - a modal barrier occludes everything under the pointer (including background rows and
    ///   sidebars outside the modal box),
    /// - the pointer rests on an open modal's empty interior,
    /// - the topmost non-occluded zone under the pointer is marked non-hoverable, or
    /// - no zone covers `(column, row)`.
    #[must_use]
    pub fn hover(&self, column: u16, row: u16) -> Option<&HitZone<T>> {
        self.topmost_zone(column, row).filter(|zone| zone.hoverable)
    }

    /// Shorthand for `self.hover(column, row).map(|zone| &zone.target)`.
    #[must_use]
    pub fn hover_target(&self, column: u16, row: u16) -> Option<&T> {
        self.hover(column, row).map(|zone| &zone.target)
    }

    /// Resolve a pointer click at `(column, row)`.
    ///
    /// Checks non-occluded zones first (`z >= self.z_floor()`). If none matches and a modal
    /// barrier is active, clicks inside the modal's box return [`HitOutcome::ModalBody`] and
    /// clicks outside return [`HitOutcome::Dismiss`] with the topmost modal's dismiss action.
    #[must_use]
    pub fn click(&self, column: u16, row: u16) -> HitOutcome<'_, T> {
        if let Some(zone) = self.topmost_zone(column, row) {
            return HitOutcome::Zone(zone);
        }
        if let Some(barrier) = self.active_barrier() {
            if barrier.contains_body(column, row) {
                HitOutcome::ModalBody
            } else {
                HitOutcome::Dismiss(&barrier.dismiss)
            }
        } else {
            HitOutcome::Miss
        }
    }

    /// Shorthand for `self.click(column, row).target()`.
    #[must_use]
    pub fn click_target(&self, column: u16, row: u16) -> Option<&T> {
        self.click(column, row).target()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Action {
        Sidebar(usize),
        Row(usize),
        HeaderSettings,
        PopoverItem,
        ModalConfirm,
        ModalCancel,
        DismissFirst,
        DismissSecond,
        ToastTrigger,
    }

    fn background_map() -> HitMap<Action> {
        let mut map = HitMap::new();
        map.push(Rect::new(0, 0, 80, 1), Z_CHROME, Action::HeaderSettings);
        map.push(Rect::new(0, 2, 20, 1), Z_BASE, Action::Sidebar(0));
        map.push(Rect::new(0, 3, 20, 1), Z_BASE, Action::Sidebar(1));
        map.push(Rect::new(22, 2, 50, 1), Z_BASE, Action::Row(0));
        map.push(Rect::new(22, 6, 50, 1), Z_BASE, Action::Row(1));
        map
    }

    #[test]
    fn modal_occludes_background_hover_and_click_both_directions() {
        // Coordinates over background sidebar, background row, and header chrome — all OUTSIDE
        // the modal rectangle `(25, 4, 30, 8)`.
        let sidebar_pt = (5, 2);
        let row_outside_pt = (23, 2);
        let header_pt = (10, 0);
        // Coordinate over a background row that also falls INSIDE the modal body (not on a button).
        let row_under_modal_body_pt = (30, 6);
        // Coordinate on a button inside the modal.
        let modal_btn_pt = (28, 9);

        // Direction 1: modal CLOSED — background coordinates hit their exact background zones.
        let closed = background_map();
        assert!(!closed.has_modal());
        assert_eq!(closed.z_floor(), 0);
        assert_eq!(
            closed.hover_target(sidebar_pt.0, sidebar_pt.1),
            Some(&Action::Sidebar(0))
        );
        assert_eq!(
            closed.click_target(sidebar_pt.0, sidebar_pt.1),
            Some(&Action::Sidebar(0))
        );
        assert_eq!(
            closed.hover_target(row_outside_pt.0, row_outside_pt.1),
            Some(&Action::Row(0))
        );
        assert_eq!(
            closed.click_target(row_outside_pt.0, row_outside_pt.1),
            Some(&Action::Row(0))
        );
        assert_eq!(
            closed.hover_target(header_pt.0, header_pt.1),
            Some(&Action::HeaderSettings)
        );
        assert_eq!(
            closed.click_target(header_pt.0, header_pt.1),
            Some(&Action::HeaderSettings)
        );
        assert_eq!(
            closed.hover_target(row_under_modal_body_pt.0, row_under_modal_body_pt.1),
            Some(&Action::Row(1))
        );
        assert_eq!(
            closed.click_target(row_under_modal_body_pt.0, row_under_modal_body_pt.1),
            Some(&Action::Row(1))
        );

        // Direction 2: modal OPEN at Z_MODAL — the EXACT same background coordinates NEVER hover
        // and NEVER fire background controls; outside clicks dismiss, body clicks absorb.
        let mut open = background_map();
        let modal_rect = Rect::new(25, 4, 30, 8);
        open.push_modal(Z_MODAL, modal_rect, Action::DismissFirst);
        open.push(Rect::new(27, 9, 10, 1), Z_MODAL, Action::ModalConfirm);
        open.push(Rect::new(40, 9, 10, 1), Z_MODAL, Action::ModalCancel);

        assert!(open.has_modal());
        assert_eq!(open.z_floor(), Z_MODAL);

        for (col, row) in [sidebar_pt, row_outside_pt, header_pt] {
            assert_eq!(
                open.hover(col, row),
                None,
                "background hover bled through modal at ({col}, {row})"
            );
            assert_eq!(
                open.click(col, row),
                HitOutcome::Dismiss(&Action::DismissFirst),
                "click outside modal at ({col}, {row}) must dismiss instead of hitting background"
            );
            assert!(open.click(col, row).is_dismiss());
            assert_eq!(open.click_target(col, row), Some(&Action::DismissFirst));
        }

        // Empty interior of modal box over a background row: no hover, click absorbed (no dismiss).
        assert_eq!(
            open.hover(row_under_modal_body_pt.0, row_under_modal_body_pt.1),
            None
        );
        assert_eq!(
            open.click(row_under_modal_body_pt.0, row_under_modal_body_pt.1),
            HitOutcome::ModalBody
        );
        assert!(
            open.click(row_under_modal_body_pt.0, row_under_modal_body_pt.1)
                .is_modal_body()
        );
        assert_eq!(
            open.click_target(row_under_modal_body_pt.0, row_under_modal_body_pt.1),
            None
        );

        // Modal's own control still hovers and clicks normally.
        assert_eq!(
            open.hover_target(modal_btn_pt.0, modal_btn_pt.1),
            Some(&Action::ModalConfirm)
        );
        assert_eq!(
            open.click(modal_btn_pt.0, modal_btn_pt.1).target(),
            Some(&Action::ModalConfirm)
        );
    }

    #[test]
    fn occlusion_holds_even_if_background_zones_are_registered_after_the_modal() {
        // Real shells sometimes paint chrome/footer after page modals; z-floor occlusion must
        // never depend on registration order.
        let mut map = HitMap::new();
        map.push_modal(Z_MODAL, Rect::new(20, 5, 20, 6), Action::DismissFirst);
        map.push(Rect::new(0, 0, 80, 1), Z_CHROME, Action::HeaderSettings);
        map.push(Rect::new(0, 2, 15, 1), Z_BASE, Action::Sidebar(0));

        assert_eq!(map.hover(5, 0), None);
        assert_eq!(map.click(5, 0), HitOutcome::Dismiss(&Action::DismissFirst));
        assert_eq!(map.hover(5, 2), None);
        assert_eq!(map.click(5, 2), HitOutcome::Dismiss(&Action::DismissFirst));
    }

    #[test]
    fn stacked_modals_occlude_lower_modals_and_route_outside_clicks_to_topmost() {
        let mut map = background_map();

        // First modal at Z_MODAL (100) with a button at (12, 5).
        let first_rect = Rect::new(10, 3, 50, 14);
        map.push_modal(Z_MODAL, first_rect, Action::DismissFirst);
        map.push(Rect::new(12, 5, 12, 1), Z_MODAL, Action::ModalConfirm);

        // Second modal stacked above it at Z_MODAL + 10 (110).
        let second_rect = Rect::new(25, 6, 20, 6);
        map.push_modal(Z_MODAL + 10, second_rect, Action::DismissSecond);
        map.push(Rect::new(27, 9, 8, 1), Z_MODAL + 10, Action::ModalCancel);

        assert_eq!(map.z_floor(), Z_MODAL + 10);

        // Point on the FIRST modal's button (outside the second modal): must NOT hover or fire;
        // clicking it dismisses the SECOND modal.
        assert_eq!(map.hover(15, 5), None);
        assert_eq!(
            map.click(15, 5),
            HitOutcome::Dismiss(&Action::DismissSecond)
        );

        // Point on the second modal's own button works.
        assert_eq!(map.hover_target(30, 9), Some(&Action::ModalCancel));
        assert_eq!(map.click_target(30, 9), Some(&Action::ModalCancel));

        // Point on the second modal's empty body absorbs without dismissing.
        assert_eq!(map.hover(26, 7), None);
        assert_eq!(map.click(26, 7), HitOutcome::ModalBody);
    }

    #[test]
    fn equal_z_stacked_modals_prefer_the_most_recently_pushed_barrier() {
        let mut map = HitMap::new();
        map.push_modal(Z_MODAL, Rect::new(0, 0, 20, 10), Action::DismissFirst);
        map.push_modal(Z_MODAL, Rect::new(30, 0, 20, 10), Action::DismissSecond);

        // Inside the first modal's rect, outside the second: dismissed by the second.
        assert_eq!(map.click(5, 5), HitOutcome::Dismiss(&Action::DismissSecond));
        // Inside the second modal's rect: absorbed.
        assert_eq!(map.click(35, 5), HitOutcome::ModalBody);
    }

    #[test]
    fn zones_above_the_modal_z_level_such_as_toasts_remain_interactive() {
        let mut map = background_map();
        map.push_modal(Z_MODAL, Rect::new(20, 5, 30, 10), Action::DismissFirst);
        map.push(Rect::new(60, 1, 18, 2), Z_TOAST, Action::ToastTrigger);

        assert_eq!(map.hover_target(65, 1), Some(&Action::ToastTrigger));
        assert_eq!(map.click_target(65, 1), Some(&Action::ToastTrigger));
    }

    #[test]
    fn non_modal_popover_wins_where_overlapping_without_occluding_rest_of_screen() {
        let mut map = background_map();
        map.push(Rect::new(22, 2, 10, 3), Z_POPOVER, Action::PopoverItem);

        assert!(!map.has_modal());
        // Overlapping area hits the popover.
        assert_eq!(map.hover_target(25, 2), Some(&Action::PopoverItem));
        assert_eq!(map.click_target(25, 2), Some(&Action::PopoverItem));
        // Non-overlapping background row and sidebar stay fully interactive.
        assert_eq!(map.hover_target(5, 2), Some(&Action::Sidebar(0)));
        assert_eq!(map.hover_target(40, 2), Some(&Action::Row(0)));
    }

    #[test]
    fn non_hoverable_higher_zone_suppresses_hover_underneath_it() {
        let mut map = HitMap::new();
        map.push(Rect::new(0, 0, 20, 5), Z_BASE, Action::Row(0));
        map.push_non_hoverable(Rect::new(5, 1, 10, 3), Z_POPOVER, Action::PopoverItem);

        // Under the non-hoverable cover: no hover bleed-through, but click hits the cover.
        assert_eq!(map.hover(7, 2), None);
        assert_eq!(map.click_target(7, 2), Some(&Action::PopoverItem));
        // Beside the cover: hover hits the row.
        assert_eq!(map.hover_target(2, 2), Some(&Action::Row(0)));
    }

    #[test]
    fn painter_order_breaks_same_z_ties_and_edges_are_exclusive() {
        let mut map = HitMap::new();
        map.push(Rect::new(0, 0, 10, 1), Z_BASE, Action::Row(0));
        map.push(Rect::new(5, 0, 10, 1), Z_BASE, Action::Row(1));

        assert_eq!(map.hover_target(4, 0), Some(&Action::Row(0)));
        assert_eq!(map.hover_target(5, 0), Some(&Action::Row(1)));
        assert_eq!(map.hover_target(14, 0), Some(&Action::Row(1)));
        assert_eq!(map.hover(15, 0), None);
        assert!(map.click(15, 0).is_miss());
    }

    #[test]
    fn empty_rects_never_match_and_empty_modal_rect_still_allows_dismissal() {
        let mut map = HitMap::new();
        map.push(Rect::new(5, 5, 0, 3), Z_BASE, Action::Row(0));
        map.push(Rect::new(5, 5, 3, 0), Z_BASE, Action::Row(1));
        assert_eq!(map.hover(5, 5), None);
        assert!(map.click(5, 5).is_miss());

        map.push_modal(Z_MODAL, Rect::new(5, 5, 0, 0), Action::DismissFirst);
        assert_eq!(map.click(5, 5), HitOutcome::Dismiss(&Action::DismissFirst));
    }

    #[test]
    fn clear_removes_barriers_so_closed_modal_restores_background_hits() {
        let mut map = background_map();
        map.push_modal(Z_MODAL, Rect::new(25, 4, 30, 8), Action::DismissFirst);
        assert_eq!(map.hover(5, 2), None);
        assert_eq!(map.click(5, 2), HitOutcome::Dismiss(&Action::DismissFirst));

        // Next frame: modal is closed, only background zones are registered.
        map.clear();
        assert!(map.is_empty());
        assert!(!map.has_modal());
        map.push(Rect::new(0, 2, 20, 1), Z_BASE, Action::Sidebar(0));

        assert_eq!(map.hover_target(5, 2), Some(&Action::Sidebar(0)));
        assert_eq!(map.click_target(5, 2), Some(&Action::Sidebar(0)));
    }
}
