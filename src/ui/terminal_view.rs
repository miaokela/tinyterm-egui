//! Terminal pane: grid rendering, keyboard input, selection, scroll,
//! context menu, quick-actions toolbar and status overlays.

use crate::models::SessionStatus;
use crate::state::{AppState, PasteConfirm};
use crate::term::{self, CellMetrics};
use crate::theme;
use crate::widgets;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

pub const TERMINAL_PADDING: f32 = 8.0;

/// Seconds between auto-scroll steps while a selection is dragged past the
/// pane edge (≈25 steps/s, so it does not outrun the remote app).
const DRAG_SCROLL_INTERVAL: f64 = 0.04;

/// Everything the terminal pane needs to know about the session it renders.
///
/// `backend_id` is the SSH session id (the tab's own id for the main terminal,
/// the auxiliary session id for the side terminal), while `status`/`error`
/// describe *that* backend session.
pub struct TerminalPane<'a> {
    pub backend_id: &'a str,
    pub status: SessionStatus,
    pub error: Option<&'a str>,
    /// Only the primary terminal pane renders the top-right quick-actions
    /// toolbar; split panes hide their duplicate copy.
    pub show_quick_actions: bool,
}

pub fn show(ui: &mut Ui, app: &mut AppState, rect: Rect, pane: TerminalPane<'_>) {
    let session_id = pane.backend_id.to_string();
    let status = pane.status;

    let inner = rect.shrink(TERMINAL_PADDING);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_XS), theme::TERMINAL_BG);
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_XS),
        Stroke::new(1.0, Color32::from_rgba_premultiplied(15, 26, 34, 36)),
        StrokeKind::Inside,
    );

    match status {
        SessionStatus::Connected => {
            render_connected(ui, app, &session_id, inner);
        }
        SessionStatus::Connecting => {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            child.vertical_centered(|ui| {
                ui.add_space((inner.height() * 0.5 - 20.0).max(0.0));
                widgets::loading_blocks(ui, ui.input(|i| i.time) as f32, 1.6);
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("正在连接...")
                        // Same face as the terminal grid, so the overlay reads as
                        // part of the pane rather than as a dialog.
                        .font(theme::font_mono(theme::TEXT_MD))
                        .color(theme::CONNECTING),
                );
            });
        }
        SessionStatus::Error | SessionStatus::Disconnected => {
            render_status_overlay(ui, app, &session_id, inner, status, pane.error);
        }
    }

    // Quick-actions toolbar (only while connected).
    if status == SessionStatus::Connected && pane.show_quick_actions {
        crate::ui::quick_actions::show(ui, app, &session_id, rect);
    }
}

fn render_connected(ui: &mut Ui, app: &mut AppState, session_id: &str, rect: Rect) {
    let Some(live) = app.mgr.get(session_id) else {
        // The backend session vanished — show a hint rather than a blank pane.
        let painter = ui.painter();
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "会话已结束",
            theme::f_sm(),
            theme::TEXT_MUTED,
        );
        return;
    };

    let font_size = app.settings.font_size.max(6) as f32;
    let metrics = CellMetrics::measure(ui.ctx(), font_size);
    let (cols, rows) = term::Terminal::fit(rect, metrics);

    // ── Resize the emulator to match the pane ────────────────────────────────
    {
        let mut t = live.terminal.lock();
        if t.size() != (rows, cols) {
            t.resize(rows, cols);
        }
        t.apply_scroll();
    }

    let needs_resize = {
        let ui_state = app.terminal_ui_mut(session_id);
        if ui_state.last_size != (rows, cols) {
            ui_state.last_size = (rows, cols);
            true
        } else {
            false
        }
    };
    if needs_resize {
        app.mgr.resize(session_id, cols, rows);
        if let Some(s) = app.session_tab_mut(session_id) {
            s.cols = cols;
            s.rows = rows;
        }
    }

    // ── Painting ─────────────────────────────────────────────────────────────
    let blink = app.settings.cursor_blink;
    let cursor_style = term::CursorStyle::from_setting(&app.settings.cursor_style);
    let t_secs = ui.input(|i| i.time);
    let cursor_on = !blink || (t_secs * 1.6).fract() < 0.6;
    let selection = app.terminal_ui_mut(session_id).selection;
    {
        let t = live.terminal.lock();
        term::paint(
            ui.painter(),
            rect,
            &t,
            font_size,
            metrics,
            cursor_style,
            cursor_on,
            selection,
        );
    }
    // Search match highlight overlay.
    {
        let (search_open, matches, active_idx, query_len) = {
            let st = app.terminal_ui_mut(session_id);
            (
                st.search_open,
                st.search_matches.clone(),
                st.search_index,
                st.search_query.chars().count().max(1) as u16,
            )
        };
        if search_open && !matches.is_empty() {
            let top_line = live.terminal.lock().line_top();
            let painter = ui.painter();
            for (idx, (line, col)) in matches.iter().enumerate() {
                let row = *line - top_line;
                if row < 0 || row >= rows as i64 {
                    continue;
                }
                let x0 = rect.left() + *col as f32 * metrics.width;
                let x1 = (x0 + query_len as f32 * metrics.width).min(rect.right());
                let y0 = rect.top() + row as f32 * metrics.height;
                let r = Rect::from_min_max(
                    Pos2::new(x0, y0),
                    Pos2::new(x1, y0 + metrics.height),
                );
                let color = if idx == active_idx {
                    Color32::from_rgba_unmultiplied(0xf0, 0xa0, 0x40, 120)
                } else {
                    Color32::from_rgba_unmultiplied(0x2f, 0x7d, 0xff, 55)
                };
                painter.rect_filled(r, CornerRadius::same(2), color);
            }
        }
    }

    // ── Interaction ──────────────────────────────────────────────────────────
    let response = ui.interact(rect, ui.id().with(("term", session_id)), Sense::click_and_drag());
    let ctx = ui.ctx().clone();

    // Focus handling: the terminal takes focus whenever nothing else owns it,
    // so typing works immediately after switching tabs — but never steals it
    // from a modal's text field.
    if response.clicked() {
        ctx.memory_mut(|m| m.request_focus(response.id));
        // A plain click (not a drag) drops the previous selection.
        app.terminal_ui_mut(session_id).selection = term::Selection::default();
    }
    let mut has_focus = ctx.memory(|m| m.has_focus(response.id));
    if !has_focus && ctx.memory(|m| m.focused().is_none()) && !app.overlay_owns_keyboard() {
        ctx.memory_mut(|m| m.request_focus(response.id));
        has_focus = true;
    }

    // While the terminal owns the keyboard it must keep every keystroke.
    // egui's focus navigation otherwise treats Tab / arrow keys / Escape as
    // "move focus to the next widget": focus jumps out of the terminal into
    // the surrounding UI and typing stops reaching the shell. The lock filter
    // keeps those keys inside the terminal (they are still delivered as normal
    // events, so `encode_key` sends \t, \x1b[A, \x1b, … to the session).
    if has_focus {
        ctx.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
    }

    // ── Terminal search shortcut (Cmd/Ctrl+F) ────────────────────────────────
    if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F))
        && !app.overlay_owns_keyboard()
    {
        let st = app.terminal_ui_mut(session_id);
        st.search_open = true;
        st.search_focus = true;
    }

    // ── Mouse reporting (TUI apps such as htop / vim) ────────────────────────
    let (mouse_mode, mouse_sgr, alternate_screen, app_cursor) = {
        let t = live.terminal.lock();
        let screen = t.screen();
        (
            screen.mouse_protocol_mode(),
            matches!(
                screen.mouse_protocol_encoding(),
                vt100::MouseProtocolEncoding::Sgr
            ),
            screen.alternate_screen(),
            screen.application_cursor(),
        )
    };
    let mouse_reporting = mouse_mode != vt100::MouseProtocolMode::None
        && !ctx.input(|i| i.modifiers.shift);
    if mouse_reporting {
        let mut reports: Vec<String> = Vec::new();
        let mods = ctx.input(|i| i.modifiers);
        let mod_bits = (if mods.shift { 4 } else { 0 })
            + (if mods.alt { 8 } else { 0 })
            + (if mods.command || mods.ctrl { 16 } else { 0 });
        let cell_of = |pos: Pos2| term::Terminal::cell_at(rect, metrics, pos, cols, rows);
        if let Some(pos) = response.interact_pointer_pos() {
            let (c, r) = cell_of(pos);
            let motion = response.dragged();
            if response.clicked() || response.drag_started() {
                reports.push(mouse_seq(0 + mod_bits, c, r, false, motion, mouse_sgr));
            }
            if response.drag_stopped() || response.secondary_clicked() {
                reports.push(mouse_seq(0 + mod_bits, c, r, true, motion, mouse_sgr));
            } else if response.dragged() {
                reports.push(mouse_seq(0 + mod_bits, c, r, false, true, mouse_sgr));
            }
        }
        if response.hovered() {
            let wheel = ctx.input(|i| i.smooth_scroll_delta.y);
            if wheel.abs() > 0.5 {
                let (c, r) = ctx
                    .input(|i| i.pointer.hover_pos())
                    .map(cell_of)
                    .unwrap_or((0, 0));
                let button = if wheel > 0.0 { 64 } else { 65 };
                let times = (wheel.abs() / metrics.height).ceil().clamp(1.0, 5.0) as usize;
                for _ in 0..times {
                    reports.push(mouse_seq(button + mod_bits, c, r, false, false, mouse_sgr));
                }
            }
        }
        if !reports.is_empty() {
            app.mgr.write(session_id, reports.concat().into_bytes());
        }
    }

    // Selection drag (disabled while the app owns the mouse, unless Shift).
    // The selection stores absolute line numbers (see `term::Selection`) so the
    // anchor survives fractional/remote scrolling below.
    if response.drag_started() && !mouse_reporting {
        if let Some(pos) = response.interact_pointer_pos() {
            let (c, r) = term::Terminal::cell_at(rect, metrics, pos, cols, rows);
            let line = {
                let mut t = live.terminal.lock();
                t.begin_selection();
                t.line_top() + r as i64
            };
            let ui_state = app.terminal_ui_mut(session_id);
            ui_state.selection = term::Selection {
                start: (line, c),
                end: (line, c),
                active: true,
            };
            ui_state.dragging = true;
            ui_state.drag_scroll_at = 0.0;
        }
    }
    if response.dragged() && !mouse_reporting && app.terminal_ui_mut(session_id).dragging {
        if let Some(pos) = response.interact_pointer_pos() {
            let (c, r) = term::Terminal::cell_at(rect, metrics, pos, cols, rows);
            let line = live.terminal.lock().line_top() + r as i64;
            let ui_state = app.terminal_ui_mut(session_id);
            ui_state.selection.end = (line, c);
        }
    }

    // ── Drag auto-scroll ────────────────────────────────────────────────────
    // Dragging past the top/bottom edge keeps scrolling so a selection can be
    // taller than the pane. The primary screen scrolls its local scrollback;
    // the alternate screen (vim, less, …) has none, so the remote app is asked
    // to scroll and the lines leaving the top are captured for the copy.
    if app.terminal_ui_mut(session_id).dragging && !ctx.input(|i| i.pointer.primary_down()) {
        // The release can be missed when the button comes up outside the
        // window; never keep scrolling after the drag actually ended.
        app.terminal_ui_mut(session_id).dragging = false;
    }
    if app.terminal_ui_mut(session_id).dragging && !app.overlay_owns_keyboard() {
        let pointer = ctx.input(|i| i.pointer.interact_pos());
        let edge = pointer.and_then(|pos| {
            let below = pos.y - rect.bottom();
            let above = rect.top() - pos.y;
            if below > 0.0 {
                Some((false, below))
            } else if above > 0.0 {
                Some((true, above))
            } else {
                None
            }
        });

        if let (Some(pos), Some((towards_older, excess))) = (pointer, edge) {
            let now = ctx.input(|i| i.time);
            let due = {
                let ui_state = app.terminal_ui_mut(session_id);
                if now >= ui_state.drag_scroll_at {
                    ui_state.drag_scroll_at = now + DRAG_SCROLL_INTERVAL;
                    true
                } else {
                    false
                }
            };
            let lines = ((excess / metrics.height).ceil() as i32).clamp(1, 6);

            if due {
                if alternate_screen {
                    // Ask the TUI to scroll: a wheel report when it owns the
                    // mouse, otherwise cursor keys (same as the wheel handler).
                    let mut reports = String::new();
                    if mouse_mode != vt100::MouseProtocolMode::None {
                        let button = if towards_older { 64 } else { 65 };
                        let (c, r) = term::Terminal::cell_at(rect, metrics, pos, cols, rows);
                        for _ in 0..lines {
                            reports.push_str(&mouse_seq(button, c, r, false, false, mouse_sgr));
                        }
                    } else {
                        let key = if towards_older {
                            egui::Key::ArrowUp
                        } else {
                            egui::Key::ArrowDown
                        };
                        if let Some(bytes) =
                            term::encode_key(Some(key), "", false, false, false, app_cursor)
                        {
                            reports = bytes.repeat(lines as usize);
                        }
                    }
                    if !reports.is_empty() {
                        app.mgr.write(session_id, reports.into_bytes());
                    }
                } else {
                    let delta = if towards_older { lines } else { -lines };
                    live.terminal.lock().scroll_by(delta);
                }
            }

            // Keep the moving end of the selection pinned to the edge being
            // dragged past, even when a remote scroll arrives a frame later.
            let (top, visible_rows) = {
                let t = live.terminal.lock();
                (t.line_top(), t.size().0)
            };
            let end_line = if towards_older {
                top
            } else {
                top + visible_rows as i64 - 1
            };
            let col = term::Terminal::cell_at(rect, metrics, pos, cols, rows).0;
            app.terminal_ui_mut(session_id).selection.end = (end_line, col);
            ctx.request_repaint();
        }
    }

    if response.drag_stopped() {
        app.terminal_ui_mut(session_id).dragging = false;
    }

    // Right click → context menu
    if response.secondary_clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            app.terminal_ui_mut(session_id).context_menu = Some(pos);
        }
    }

    // Scroll wheel.
    //
    // Three cases:
    //  * the app owns the mouse → the wheel was already sent above as a mouse
    //    report (vim with `set mouse=a` scrolls itself);
    //  * alternate screen without mouse reporting → translate the wheel to
    //    cursor-up/down keys, like xterm's alternate-scroll mode. The alternate
    //    grid has no scrollback, so local scrolling would do nothing; this is
    //    what makes vim/less scroll even when they did not enable the mouse;
    //  * primary screen → scroll the local scrollback.
    if mouse_reporting {
        app.terminal_ui_mut(session_id).wheel_accum = 0.0;
    } else if response.hovered() && !app.overlay_owns_keyboard() {
        let delta = ctx.input(|i| i.smooth_scroll_delta.y);
        if delta.abs() > 0.01 {
            let step = metrics.height.max(1.0);
            let mut arrows: Option<(String, usize)> = None;
            let mut scroll_lines = 0i32;
            {
                let ui_state = app.terminal_ui_mut(session_id);
                ui_state.wheel_accum += delta;

                if alternate_screen {
                    let notches = (ui_state.wheel_accum.abs() / step).floor() as usize;
                    if notches > 0 {
                        let direction = ui_state.wheel_accum.signum();
                        ui_state.wheel_accum -= direction * step * notches as f32;
                        let key = if direction > 0.0 {
                            egui::Key::ArrowUp
                        } else {
                            egui::Key::ArrowDown
                        };
                        if let Some(bytes) =
                            term::encode_key(Some(key), "", false, false, false, app_cursor)
                        {
                            arrows = Some((bytes, notches.min(8)));
                        }
                    }
                } else {
                    let lines = (ui_state.wheel_accum / step).trunc() as i32;
                    if lines != 0 {
                        ui_state.wheel_accum -= lines as f32 * step;
                        scroll_lines = lines;
                    }
                }
            }

            if let Some((bytes, times)) = arrows {
                app.mgr.write(session_id, bytes.repeat(times).into_bytes());
            }
            if scroll_lines != 0 {
                live.terminal.lock().scroll_by(scroll_lines);
            }
        }
    }

    // ── Keyboard input ───────────────────────────────────────────────────────
    // A dialog above the terminal (the paste confirmation, a generic confirm,
    // the login prompt, …) owns Enter/Escape while it is open. Without this
    // guard the focused terminal would consume the same key press and write it
    // to the shell before the dialog handles it.
    if has_focus && !app.overlay_owns_keyboard() {
        let events = ctx.input(|i| i.events.clone());
        let mut to_send: Vec<String> = Vec::new();
        let mut paste: Option<String> = None;

        for event in events {
            match event {
                egui::Event::Text(text) => {
                    let mods = ctx.input(|i| i.modifiers);
                    if mods.command || mods.alt {
                        continue;
                    }
                    if !text.is_empty() {
                        to_send.push(text);
                    }
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: _,
                    modifiers,
                    ..
                } => {
                    if modifiers.command {
                        // Cmd+C / Cmd+V are handled below.
                        continue;
                    }
                    if let Some(bytes) = term::encode_key(
                        Some(key),
                        "",
                        modifiers.ctrl,
                        modifiers.alt,
                        modifiers.shift,
                        app_cursor,
                    ) {
                        // Plain printable keys are delivered through Event::Text.
                        let is_plain = !modifiers.ctrl
                            && !modifiers.alt
                            && is_plain_key(key);
                        if !is_plain {
                            to_send.push(bytes);
                        }
                    } else if modifiers.alt {
                        if let Some(ch) = alt_char(key) {
                            to_send.push(format!("\x1b{ch}"));
                        }
                    }
                }
                egui::Event::Paste(text) => {
                    paste = Some(text);
                }
                egui::Event::Copy => {
                    let selection = app.terminal_ui_mut(session_id).selection;
                    let text = live.terminal.lock().selected_text(selection);
                    if !text.is_empty() {
                        ctx.copy_text(text);
                        app.toast("复制成功", crate::session::ToastKind::Success);
                    }
                }
                _ => {}
            }
        }

        // Cmd+C / Cmd+V
        let (cmd_c, cmd_v) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::C),
                i.modifiers.command && i.key_pressed(egui::Key::V),
            )
        });
        if cmd_c {
            let selection = app.terminal_ui_mut(session_id).selection;
            let text = live.terminal.lock().selected_text(selection);
            if !text.is_empty() {
                ctx.copy_text(text);
                app.toast("复制成功", crate::session::ToastKind::Success);
            }
        }
        if cmd_v {
            if let Ok(text) = read_clipboard(&ctx) {
                if !text.is_empty() {
                    paste = Some(text);
                }
            }
        }

        if !to_send.is_empty() {
            let data = to_send.concat();
            app.mgr.write(session_id, data.into_bytes());
            live.terminal.lock().scroll_to_bottom();
        }
        if let Some(text) = paste {
            app.paste_confirm = Some(PasteConfirm {
                text: normalize_paste(text),
                session_id: session_id.to_string(),
            });
        }
    }

    // ── Search bar overlay ───────────────────────────────────────────────────
    {
        let search_open = app.terminal_ui_mut(session_id).search_open;
        if search_open {
            let bar_w = 280.0;
            let bar_rect = Rect::from_min_size(
                Pos2::new(rect.right() - bar_w - 10.0, rect.top() + 42.0),
                Vec2::new(bar_w, 30.0),
            );
            let painter = ui.painter().clone();
            painter.rect_filled(
                bar_rect,
                CornerRadius::same(theme::RADIUS_SM),
                Color32::from_rgba_premultiplied(10, 17, 29, 245),
            );
            painter.rect_stroke(
                bar_rect,
                CornerRadius::same(theme::RADIUS_SM),
                Stroke::new(1.0, theme::BORDER_ACTIVE),
                StrokeKind::Inside,
            );
            let clear_rect = Rect::from_center_size(
                Pos2::new(bar_rect.right() - 14.0, bar_rect.center().y),
                Vec2::splat(20.0),
            );
            let next_rect = Rect::from_center_size(
                Pos2::new(bar_rect.right() - 48.0, bar_rect.center().y),
                Vec2::splat(20.0),
            );
            let prev_rect = Rect::from_center_size(
                Pos2::new(bar_rect.right() - 72.0, bar_rect.center().y),
                Vec2::splat(20.0),
            );
            let count_rect = Rect::from_min_size(
                Pos2::new(bar_rect.right() - 112.0, bar_rect.top()),
                Vec2::new(38.0, 30.0),
            );
            let r_clear = ui.interact(
                clear_rect,
                ui.id().with(("term-search-close", session_id)),
                Sense::click(),
            );
            let r_prev = ui.interact(
                prev_rect,
                ui.id().with(("term-search-prev", session_id)),
                Sense::click(),
            );
            let r_next = ui.interact(
                next_rect,
                ui.id().with(("term-search-next", session_id)),
                Sense::click(),
            );
            widgets::cross(
                &painter,
                clear_rect.center(),
                8.0,
                if r_clear.hovered() {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_MUTED
                },
            );
            widgets::chevron(
                &painter,
                prev_rect.center(),
                7.0,
                true,
                if r_prev.hovered() {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                },
            );
            widgets::chevron(
                &painter,
                next_rect.center(),
                7.0,
                false,
                if r_next.hovered() {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_SECONDARY
                },
            );

            let input_id = ui.id().with(("term-search-input", session_id));
            let input_rect = Rect::from_min_max(
                Pos2::new(bar_rect.left() + 8.0, bar_rect.top() + 4.0),
                Pos2::new(count_rect.left() - 4.0, bar_rect.bottom() - 4.0),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(input_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            let (previous_query, mut query, focus_now) = {
                let st = app.terminal_ui_mut(session_id);
                let focus = st.search_focus;
                st.search_focus = false;
                (st.search_query.clone(), st.search_query.clone(), focus)
            };
            if focus_now {
                ctx.memory_mut(|m| m.request_focus(input_id));
            }
            let resp = child.add(
                egui::TextEdit::singleline(&mut query)
                    .id(input_id)
                    .frame(egui::Frame::NONE)
                    .text_color(theme::TEXT_PRIMARY)
                    .font(theme::f_sm())
                    .hint_text(
                        egui::RichText::new("搜索终端内容...")
                            .size(theme::TEXT_XS)
                            .color(theme::TEXT_MUTED),
                    )
                    .desired_width(input_rect.width()),
            );
            if query != previous_query {
                let matches = live.terminal.lock().search(&query);
                let st = app.terminal_ui_mut(session_id);
                st.search_query = query.clone();
                st.search_matches = matches;
                st.search_index = 0;
                if let Some(&(line, _)) = st.search_matches.first() {
                    live.terminal.lock().scroll_to_line(line);
                }
            }
            let (match_count, mut idx) = {
                let st = app.terminal_ui_mut(session_id);
                (st.search_matches.len(), st.search_index)
            };
            if r_next.clicked() && match_count > 0 {
                idx = (idx + 1) % match_count;
                let st = app.terminal_ui_mut(session_id);
                st.search_index = idx;
                let line = st.search_matches[idx].0;
                live.terminal.lock().scroll_to_line(line);
            }
            if r_prev.clicked() && match_count > 0 {
                idx = (idx + match_count - 1) % match_count;
                let st = app.terminal_ui_mut(session_id);
                st.search_index = idx;
                let line = st.search_matches[idx].0;
                live.terminal.lock().scroll_to_line(line);
            }
            let count_text = if match_count == 0 {
                "0/0".to_string()
            } else {
                format!("{}/{}", idx + 1, match_count)
            };
            painter.text(
                count_rect.center(),
                Align2::CENTER_CENTER,
                count_text,
                theme::font_sans(theme::TEXT_XS - 2.0),
                theme::TEXT_MUTED,
            );
            let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if r_clear.clicked() || escape {
                let st = app.terminal_ui_mut(session_id);
                st.search_open = false;
                st.search_matches.clear();
                st.search_query.clear();
                ctx.memory_mut(|m| m.surrender_focus(input_id));
            }
            let _ = resp;
        }
    }

    // ── Context menu ─────────────────────────────────────────────────────────
    if let Some(pos) = app.terminal_ui_mut(session_id).context_menu {
        let has_selection = {
            let selection = app.terminal_ui_mut(session_id).selection;
            !live.terminal.lock().selected_text(selection).is_empty()
        };
        let menu_rect = Rect::from_min_size(pos, Vec2::new(140.0, 74.0));
        let screen = ctx.input(|i| i.viewport_rect());
        let mut menu_rect = menu_rect;
        if menu_rect.right() > screen.right() {
            menu_rect = menu_rect.translate(Vec2::new(screen.right() - menu_rect.right() - 4.0, 0.0));
        }
        if menu_rect.bottom() > screen.bottom() {
            menu_rect = menu_rect.translate(Vec2::new(0.0, screen.bottom() - menu_rect.bottom() - 4.0));
        }

        let mut close = false;
        let painter = ui.painter().clone();
        painter.rect_filled(
            menu_rect,
            CornerRadius::same(theme::RADIUS_SM),
            Color32::from_rgba_premultiplied(11, 26, 49, 245),
        );
        painter.rect_stroke(
            menu_rect,
            CornerRadius::same(theme::RADIUS_SM),
            Stroke::new(1.0, Color32::from_rgba_premultiplied(38, 61, 97, 89)),
            StrokeKind::Inside,
        );

        let items = [("复制", has_selection), ("粘贴", true)];
        for (i, (label, enabled)) in items.iter().enumerate() {
            let item_rect = Rect::from_min_size(
                Pos2::new(menu_rect.left() + 6.0, menu_rect.top() + 6.0 + i as f32 * 31.0),
                Vec2::new(menu_rect.width() - 12.0, 28.0),
            );
            let r = ui.interact(
                item_rect,
                ui.id().with(("term-menu", session_id, i)),
                if *enabled { Sense::click() } else { Sense::hover() },
            );
            if r.hovered() && *enabled {
                ui.painter().rect_filled(
                    item_rect,
                    CornerRadius::same(theme::RADIUS_XS),
                    Color32::from_rgba_premultiplied(28, 49, 84, 160),
                );
            }
            ui.painter().text(
                Pos2::new(item_rect.left() + 10.0, item_rect.center().y),
                Align2::LEFT_CENTER,
                *label,
                theme::f_xs(),
                if *enabled {
                    theme::TEXT_PRIMARY
                } else {
                    theme::TEXT_MUTED
                },
            );
            if r.clicked() && *enabled {
                close = true;
                if i == 0 {
                    let selection = app.terminal_ui_mut(session_id).selection;
                    let text = live.terminal.lock().selected_text(selection);
                    if !text.is_empty() {
                        ctx.copy_text(text);
                        app.toast("复制成功", crate::session::ToastKind::Success);
                    }
                } else {
                    match read_clipboard(&ctx) {
                        Ok(text) if !text.is_empty() => {
                            app.paste_confirm = Some(PasteConfirm {
                                text: normalize_paste(text),
                                session_id: session_id.to_string(),
                            });
                        }
                        _ => app.toast("剪贴板为空", crate::session::ToastKind::Info),
                    }
                }
            }
        }

        // Click anywhere else closes the menu.
        if ctx.input(|i| i.pointer.any_click()) && !menu_rect.contains(
            ctx.input(|i| i.pointer.interact_pos().unwrap_or(Pos2::ZERO)),
        ) {
            close = true;
        }
        if close {
            app.terminal_ui_mut(session_id).context_menu = None;
        }
    }
}

fn alt_char(key: egui::Key) -> Option<char> {
    use egui::Key::*;
    Some(match key {
        A => 'a',
        B => 'b',
        C => 'c',
        D => 'd',
        E => 'e',
        F => 'f',
        G => 'g',
        H => 'h',
        I => 'i',
        J => 'j',
        K => 'k',
        L => 'l',
        M => 'm',
        N => 'n',
        O => 'o',
        P => 'p',
        Q => 'q',
        R => 'r',
        S => 's',
        T => 't',
        U => 'u',
        V => 'v',
        W => 'w',
        X => 'x',
        Y => 'y',
        Z => 'z',
        Num0 => '0',
        Num1 => '1',
        Num2 => '2',
        Num3 => '3',
        Num4 => '4',
        Num5 => '5',
        Num6 => '6',
        Num7 => '7',
        Num8 => '8',
        Num9 => '9',
        _ => return None,
    })
}

/// Encode one mouse event: SGR (`\x1b[<b;x;yM/m`) or legacy X10.
fn mouse_seq(button: u8, col: u16, row: u16, release: bool, motion: bool, sgr: bool) -> String {
    let mut b = button;
    if motion {
        b += 32;
    }
    let x = col as u32 + 1;
    let y = row as u32 + 1;
    if sgr {
        let final_byte = if release { 'm' } else { 'M' };
        format!("\x1b[<{b};{x};{y}{final_byte}")
    } else {
        let cb = if release { 3 } else { b } + 32;
        format!("\x1b[M{}{}{}", (cb as char), (32 + x) as u8 as char, (32 + y) as u8 as char)
    }
}

/// True for keys that produce printable text via `Event::Text`.
fn is_plain_key(key: egui::Key) -> bool {
    use egui::Key::*;
    matches!(
        key,
        A | B | C | D | E | F | G | H | I | J | K | L | M | N | O | P | Q | R | S | T | U | V
            | W | X | Y | Z
            | Num0 | Num1 | Num2 | Num3 | Num4 | Num5 | Num6 | Num7 | Num8 | Num9
            | Space | Minus | Equals | Plus | Period | Comma | Semicolon | Quote | Slash
            | Backslash | OpenBracket | CloseBracket | Backtick
    )
}

/// Normalize clipboard line endings before they reach the PTY.
///
/// macOS usually gives us `\n`, but text copied from Windows apps or generated
/// by other tools can arrive as CRLF/CR. Remote editors then see a stray `^M`
/// at every line end, which shows up as broken indentation/blank lines.
pub(crate) fn normalize_paste(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/// Read the clipboard.
///
/// Prefers the `Paste` event egui already delivered this frame (keyboard
/// paste), and otherwise reads the OS clipboard directly so the right-click
/// menu's "粘贴" works too.
fn read_clipboard(ctx: &egui::Context) -> Result<String, ()> {
    if let Some(text) = ctx.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::Paste(t) => Some(t.clone()),
            _ => None,
        })
    }) {
        return Ok(text);
    }
    arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.get_text())
        .map_err(|_| ())
}

fn render_status_overlay(
    ui: &mut Ui,
    app: &mut AppState,
    session_id: &str,
    rect: Rect,
    status: SessionStatus,
    error: Option<&str>,
) {
    let is_error = status == SessionStatus::Error;
    let error_text = error
        .map(|s| s.to_string())
        .or_else(|| app.session_tab(session_id).and_then(|(_, s)| s.error.clone()))
        .unwrap_or_default();
    let is_auth_error = is_error
        && {
            let lower = error_text.to_lowercase();
            lower.contains("auth")
                || lower.contains("password")
                || lower.contains("credential")
                || lower.contains("permission denied")
        };

    let bg = if is_error {
        Color32::from_rgba_premultiplied(7, 5, 16, 232)
    } else {
        Color32::from_rgba_premultiplied(9, 11, 16, 200)
    };
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_PANEL), bg);

    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink(24.0))
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    child.add_space((rect.height() * 0.5 - 70.0).max(0.0));
    child.label(
        egui::RichText::new(if is_error { "⚠ 连接失败" } else { "⚠ 连接已断开" })
            .size(theme::TEXT_LG)
            .strong()
            .color(if is_error {
                theme::ERROR
            } else {
                theme::TEXT_PRIMARY
            }),
    );
    child.add_space(6.0);
    child.label(
        egui::RichText::new(theme::truncate(
            &child.painter(),
            &error_text,
            &theme::font_mono(theme::TEXT_XS),
            rect.width() - 60.0,
        ))
        .size(theme::TEXT_XS)
        .monospace()
        .color(theme::TEXT_MUTED),
    );

    if is_auth_error {
        child.add_space(10.0);
        let mut password = app
            .reconnect_passwords
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        let response = widgets::text_input(&mut child, &mut password, "输入密码重试...", 200.0, true);
        if response.changed() {
            app.reconnect_passwords
                .insert(session_id.to_string(), password.clone());
        }
    }

    child.add_space(12.0);
    if widgets::ghost_button(&mut child, "↺ 重新连接", true).clicked() {
        let password = app.reconnect_passwords.get(session_id).cloned();
        app.reconnect_session(session_id, password.as_deref());
    }
}

