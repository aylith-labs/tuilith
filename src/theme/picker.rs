//! Interactive picker for `tuilith`'s shared built-in theme catalog.
//!
//! Displays compact colour swatches alongside each theme's name, an optional trailing variant label
//! (`latte`, `light`, `dawn`, `host`, …), and a checkmark on the currently saved theme. Moving the
//! cursor or hovering returns [`PickerOutcome::Preview`] so the caller can preview themes live;
//! `Esc` returns [`PickerOutcome::Cancelled`] with the original slug so the caller reverts cleanly;
//! `Enter` or a click returns [`PickerOutcome::Committed`].
//!
//! Scrollbars are reserved through [`crate::scroll::Area`] so they never overlap variant labels,
//! and [`ThemePicker::render_with_hits`] registers every visible row into a [`crate::hit::HitMap`].

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::hit::HitMap;
use crate::scroll;

use super::{BuiltInTheme, Palette, all_themes, canonical_name, find_theme};

/// Canonical slug used for the optional leading system/auto-following entry.
pub const AUTO_SLUG: &str = "auto";

/// One selectable entry in a [`PickerState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerOption {
    /// Optional leading entry that follows the host terminal's light/dark appearance.
    Auto {
        /// Display label (for example `"Auto (follow terminal)"`).
        label: String,
    },
    /// One of `tuilith`'s built-in catalog themes.
    BuiltIn(&'static BuiltInTheme),
}

impl PickerOption {
    /// Canonical slug for this entry (`"auto"` or the built-in theme's slug).
    #[must_use]
    pub const fn slug(&self) -> &'static str {
        match self {
            Self::Auto { .. } => AUTO_SLUG,
            Self::BuiltIn(theme) => theme.slug,
        }
    }

    /// Display label rendered in the picker row.
    #[must_use]
    pub fn display_name(&self) -> &str {
        match self {
            Self::Auto { label } => label.as_str(),
            Self::BuiltIn(theme) => theme.display_name,
        }
    }

    /// Built-in theme metadata when this entry is not [`Self::Auto`].
    #[must_use]
    pub const fn built_in(&self) -> Option<&'static BuiltInTheme> {
        match self {
            Self::Auto { .. } => None,
            Self::BuiltIn(theme) => Some(*theme),
        }
    }
}

/// Result of driving a [`PickerState`] with a key, hover, or click.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerOutcome {
    /// State did not change.
    Pending,
    /// Highlight moved to `slug`; caller should preview it live without persisting.
    Preview(&'static str),
    /// User accepted `slug`; caller should persist it.
    Committed(&'static str),
    /// User cancelled; caller should revert to `revert_to`.
    Cancelled {
        /// Canonical slug that was active when the picker opened.
        revert_to: String,
    },
}

/// Stateful controller for choosing a theme from `tuilith`'s catalog.
#[derive(Debug, Clone)]
pub struct PickerState {
    options: Vec<PickerOption>,
    selected: usize,
    scroll: usize,
    hovered: Option<usize>,
    original_slug: String,
    open: bool,
}

impl PickerState {
    /// Build a picker containing every built-in theme, selecting `current_slug` if known.
    #[must_use]
    pub fn catalog(current_slug: &str) -> Self {
        let options: Vec<PickerOption> = all_themes().iter().map(PickerOption::BuiltIn).collect();
        Self::from_options(options, current_slug)
    }

    /// Build a picker with a leading `"Auto (follow terminal)"` entry followed by all built-in
    /// themes. Pass `None` (or `"auto"`) when auto mode is currently active.
    #[must_use]
    pub fn catalog_with_auto(current_slug: Option<&str>) -> Self {
        let mut options = Vec::with_capacity(all_themes().len() + 1);
        options.push(PickerOption::Auto {
            label: "Auto (follow terminal)".to_string(),
        });
        options.extend(all_themes().iter().map(PickerOption::BuiltIn));
        Self::from_options(options, current_slug.unwrap_or(AUTO_SLUG))
    }

    fn from_options(options: Vec<PickerOption>, current_slug: &str) -> Self {
        let normalized = normalize_slug(current_slug);
        let selected = options
            .iter()
            .position(|opt| opt.slug() == normalized)
            .unwrap_or(0);
        let original_slug = options
            .get(selected)
            .map_or_else(|| normalized.clone(), |opt| opt.slug().to_string());
        Self {
            options,
            selected,
            scroll: 0,
            hovered: None,
            original_slug,
            open: false,
        }
    }

    /// Open the picker anchored at `current_slug` (saved for revert on cancel).
    pub fn open(&mut self, current_slug: &str) {
        let normalized = normalize_slug(current_slug);
        if let Some(idx) = self.options.iter().position(|opt| opt.slug() == normalized) {
            self.selected = idx;
            self.original_slug = self.options[idx].slug().to_string();
        } else {
            self.original_slug = normalized;
        }
        self.hovered = None;
        self.open = true;
    }

    /// Close the picker without emitting a cancel outcome.
    pub const fn close(&mut self) {
        self.open = false;
        self.hovered = None;
    }

    /// Whether the picker is currently open.
    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    /// All selectable entries.
    #[must_use]
    pub fn options(&self) -> &[PickerOption] {
        &self.options
    }

    /// Index of the currently highlighted entry.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Top visible row index.
    #[must_use]
    pub const fn scroll(&self) -> usize {
        self.scroll
    }

    /// Currently hovered option index, if any.
    #[must_use]
    pub const fn hovered(&self) -> Option<usize> {
        self.hovered
    }

    /// Slug that was active when the picker was opened (or last committed).
    #[must_use]
    pub fn original_slug(&self) -> &str {
        &self.original_slug
    }

    /// Canonical slug of the currently highlighted entry.
    #[must_use]
    pub fn selected_slug(&self) -> &'static str {
        self.options
            .get(self.selected)
            .map_or(AUTO_SLUG, PickerOption::slug)
    }

    /// Built-in theme currently highlighted, or `None` when [`PickerOption::Auto`] is selected.
    #[must_use]
    pub fn selected_theme(&self) -> Option<&'static BuiltInTheme> {
        self.options
            .get(self.selected)
            .and_then(PickerOption::built_in)
    }

    /// Move highlight to a specific index and return [`PickerOutcome::Preview`] if it changed.
    pub fn select_index(&mut self, index: usize) -> PickerOutcome {
        if self.options.is_empty() {
            return PickerOutcome::Pending;
        }
        let clamped = index.min(self.options.len() - 1);
        if clamped == self.selected {
            return PickerOutcome::Pending;
        }
        self.selected = clamped;
        PickerOutcome::Preview(self.options[clamped].slug())
    }

    /// Move highlight up by one row (clamped at the top).
    pub fn move_up(&mut self) -> PickerOutcome {
        self.select_index(self.selected.saturating_sub(1))
    }

    /// Move highlight down by one row (clamped at the bottom).
    pub fn move_down(&mut self) -> PickerOutcome {
        self.select_index(self.selected.saturating_add(1))
    }

    /// Move highlight to the first row.
    pub fn move_first(&mut self) -> PickerOutcome {
        self.select_index(0)
    }

    /// Move highlight to the last row.
    pub fn move_last(&mut self) -> PickerOutcome {
        self.select_index(self.options.len().saturating_sub(1))
    }

    /// Update the hovered row index and emit [`PickerOutcome::Preview`] when pointing at a row.
    pub fn set_hover(&mut self, index: Option<usize>) -> PickerOutcome {
        let valid = index.filter(|&i| i < self.options.len());
        if self.hovered == valid {
            return PickerOutcome::Pending;
        }
        self.hovered = valid;
        if let Some(i) = valid {
            self.selected = i;
            PickerOutcome::Preview(self.options[i].slug())
        } else {
            PickerOutcome::Pending
        }
    }

    /// Commit the currently highlighted entry and close the picker.
    pub fn commit(&mut self) -> PickerOutcome {
        let slug = self.selected_slug();
        self.original_slug = slug.to_string();
        self.open = false;
        self.hovered = None;
        PickerOutcome::Committed(slug)
    }

    /// Cancel, close the picker, and return [`PickerOutcome::Cancelled`] for revert.
    pub fn cancel(&mut self) -> PickerOutcome {
        let revert_to = self.original_slug.clone();
        if let Some(idx) = self.options.iter().position(|opt| opt.slug() == revert_to) {
            self.selected = idx;
        }
        self.open = false;
        self.hovered = None;
        PickerOutcome::Cancelled { revert_to }
    }

    /// Handle standard navigation, confirm, and cancel keys.
    pub fn handle_key(&mut self, key: KeyEvent) -> PickerOutcome {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_up(),
            KeyCode::Down | KeyCode::Char('j') => self.move_down(),
            KeyCode::Home | KeyCode::Char('g') => self.move_first(),
            KeyCode::End | KeyCode::Char('G') => self.move_last(),
            KeyCode::PageUp => self.select_index(self.selected.saturating_sub(8)),
            KeyCode::PageDown => self.select_index(self.selected.saturating_add(8)),
            KeyCode::Enter => self.commit(),
            KeyCode::Esc => self.cancel(),
            _ => PickerOutcome::Pending,
        }
    }

    /// Adjust [`scroll`](Self::scroll) so [`selected`](Self::selected) stays inside `viewport`.
    pub fn ensure_visible(&mut self, viewport: usize) {
        if viewport == 0 || self.options.is_empty() {
            self.scroll = 0;
            return;
        }
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + viewport {
            self.scroll = self.selected + 1 - viewport;
        }
        let max_scroll = self.options.len().saturating_sub(viewport);
        if self.scroll > max_scroll {
            self.scroll = max_scroll;
        }
    }
}

fn normalize_slug(slug: &str) -> String {
    let trimmed = slug.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == AUTO_SLUG {
        return AUTO_SLUG.to_string();
    }
    if let Some(theme) = find_theme(&trimmed) {
        return theme.slug.to_string();
    }
    canonical_name(&trimmed).map_or(trimmed, str::to_string)
}

/// Renderer for a [`PickerState`] with compact five-swatch previews.
#[derive(Debug, Clone, Copy)]
pub struct ThemePicker<'a> {
    palette: &'a Palette,
    show_swatches: bool,
}

impl<'a> ThemePicker<'a> {
    /// Create a picker styled with `palette` and five-swatch previews enabled.
    #[must_use]
    pub const fn new(palette: &'a Palette) -> Self {
        Self {
            palette,
            show_swatches: true,
        }
    }

    /// Toggle the five-colour swatch preview strip.
    #[must_use]
    pub const fn swatches(mut self, show: bool) -> Self {
        self.show_swatches = show;
        self
    }

    /// Draw the picker list into `area` without hit registration.
    pub fn render(&self, frame: &mut Frame, area: Rect, state: &mut PickerState) {
        let mut unused: HitMap<()> = HitMap::new();
        self.render_inner(frame, area, state, &mut unused, 0, |_| (), false);
    }

    /// Draw the picker list into `area` and register each visible row into `hits` at layer `z`.
    pub fn render_with_hits<T>(
        &self,
        frame: &mut Frame,
        area: Rect,
        state: &mut PickerState,
        hits: &mut HitMap<T>,
        z: u16,
        target: impl FnMut(usize) -> T,
    ) {
        self.render_inner(frame, area, state, hits, z, target, true);
    }

    fn render_inner<T>(
        &self,
        frame: &mut Frame,
        area: Rect,
        state: &mut PickerState,
        hits: &mut HitMap<T>,
        z: u16,
        mut target: impl FnMut(usize) -> T,
        record_hits: bool,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let region = scroll::Area::inside(area);
        let content = region.content();
        let viewport = content.height as usize;
        state.ensure_visible(viewport);

        let end = (state.scroll + viewport).min(state.options.len());
        let width = content.width as usize;

        for (row_offset, idx) in (state.scroll..end).enumerate() {
            let option = &state.options[idx];
            let is_selected = idx == state.selected;
            let is_saved = option.slug() == state.original_slug;
            let row_rect = Rect::new(content.x, content.y + row_offset as u16, content.width, 1);

            let line = self.format_row(option, width, is_selected, is_saved);
            frame.render_widget(Paragraph::new(line), row_rect);

            if record_hits {
                hits.push(row_rect, z, target(idx));
            }
        }

        if state.options.len() > viewport {
            region.bar(state.options.len(), state.scroll).draw(frame);
        }
    }

    fn format_row(
        &self,
        option: &PickerOption,
        width: usize,
        is_selected: bool,
        is_saved: bool,
    ) -> Line<'static> {
        let bg = if is_selected {
            self.palette.selection
        } else {
            self.palette.background
        };
        let fg = if is_selected {
            self.palette.accent
        } else {
            self.palette.foreground
        };
        let base_style = Style::default().bg(bg).fg(fg);
        let dim_style = Style::default().bg(bg).fg(self.palette.dim);

        let mut spans: Vec<Span<'static>> = Vec::with_capacity(10);
        let mut used = 0usize;

        let marker = if is_selected { "▸ " } else { "  " };
        spans.push(Span::styled(marker, base_style));
        used += 2;

        if self.show_swatches && width >= 18 {
            let swatches = option.built_in().map_or(
                [
                    self.palette.background,
                    self.palette.accent,
                    self.palette.ok,
                    self.palette.warn,
                    self.palette.bad,
                ],
                |theme| {
                    [
                        theme.colors.panel_bg,
                        theme.colors.accent,
                        theme.colors.green,
                        theme.colors.yellow,
                        theme.colors.blue,
                    ]
                },
            );
            for color in swatches {
                let swatch_fg = if color == Color::Reset {
                    self.palette.dim
                } else {
                    color
                };
                spans.push(Span::styled("●", Style::default().bg(bg).fg(swatch_fg)));
                used += 1;
            }
            spans.push(Span::styled(" ", base_style));
            used += 1;
        }

        let suffix = option
            .built_in()
            .and_then(|t| t.variant_label)
            .map(|label| format!(" {label}"))
            .unwrap_or_default();
        let check = if is_saved { " ✓" } else { "" };
        let trailing_width = display_width(&suffix) + display_width(check);

        let name = option.display_name();
        let avail_for_name = width.saturating_sub(used + trailing_width);
        let clipped_name = truncate_to_width(name, avail_for_name);
        let name_width = display_width(&clipped_name);
        let name_style = if is_selected {
            base_style.add_modifier(Modifier::BOLD)
        } else {
            base_style
        };
        spans.push(Span::styled(clipped_name, name_style));
        used += name_width;

        let pad = width.saturating_sub(used + trailing_width);
        if pad > 0 {
            spans.push(Span::styled(" ".repeat(pad), base_style));
        }
        if !suffix.is_empty() {
            spans.push(Span::styled(suffix, dim_style));
        }
        if !check.is_empty() {
            spans.push(Span::styled(
                check,
                Style::default().bg(bg).fg(self.palette.ok),
            ));
        }
        Line::from(spans)
    }
}

fn display_width(text: &str) -> usize {
    Span::raw(text).width()
}

fn truncate_to_width(text: &str, max_width: usize) -> String {
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut width = 0usize;
    let budget = max_width.saturating_sub(1);
    for ch in text.chars() {
        let mut buf = [0u8; 4];
        let cw = display_width(ch.encode_utf8(&mut buf));
        if width + cw > budget {
            break;
        }
        out.push(ch);
        width += cw;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::hit::Z_MODAL;
    use crate::theme::DEFAULT_DARK;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn picker_previews_reverts_on_cancel_and_commits() {
        let mut state = PickerState::catalog("terracotta");
        assert_eq!(state.selected_slug(), "terracotta");
        state.open("terracotta");
        assert!(state.is_open());

        let preview = state.handle_key(key(KeyCode::Down));
        let PickerOutcome::Preview(next_slug) = preview else {
            panic!("expected Preview outcome, got {preview:?}");
        };
        assert_ne!(next_slug, "terracotta");
        assert_eq!(state.selected_slug(), next_slug);

        let cancelled = state.handle_key(key(KeyCode::Esc));
        assert_eq!(
            cancelled,
            PickerOutcome::Cancelled {
                revert_to: "terracotta".to_string()
            }
        );
        assert!(!state.is_open());
        assert_eq!(state.selected_slug(), "terracotta");

        state.open("terracotta");
        let _ = state.handle_key(key(KeyCode::Down));
        let committed = state.handle_key(key(KeyCode::Enter));
        assert_eq!(committed, PickerOutcome::Committed(next_slug));
        assert_eq!(state.original_slug(), next_slug);
        assert!(!state.is_open());
    }

    #[test]
    fn picker_with_auto_resolves_none_and_auto_slug() {
        let state = PickerState::catalog_with_auto(None);
        assert_eq!(state.selected(), 0);
        assert_eq!(state.selected_slug(), AUTO_SLUG);
        assert!(state.selected_theme().is_none());
        assert_eq!(state.options().len(), all_themes().len() + 1);
    }

    #[test]
    fn picker_renders_and_registers_row_hits() {
        let backend = TestBackend::new(40, 8);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut state = PickerState::catalog("dracula");
        state.open("dracula");
        let mut hits = HitMap::new();

        terminal
            .draw(|frame| {
                ThemePicker::new(&DEFAULT_DARK).render_with_hits(
                    frame,
                    Rect::new(0, 0, 40, 8),
                    &mut state,
                    &mut hits,
                    Z_MODAL,
                    |idx| idx,
                );
            })
            .unwrap();

        let hit = hits.hover_target(5, 0).copied();
        assert_eq!(hit, Some(state.scroll()));
    }
}
