//! System-info modal (CPU / memory / disk), ported from `SystemInfoModal.tsx`.

use crate::state::{AppState, SystemInfoKind};
use crate::theme;
use crate::widgets;
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};

const PAGE_SIZE: usize = 15;
const MODAL_WIDTH: f32 = 720.0;
const MODAL_HEIGHT: f32 = 520.0;

pub fn parse_process_output(output: &str) -> Vec<Vec<String>> {
    parse_process_output_impl(output, false)
}

/// Parse memory-list output with an extra RSS column (KiB from `ps`),
/// converted to a compact MB/GB display string.
pub fn parse_memory_output(output: &str) -> Vec<Vec<String>> {
    parse_process_output_impl(output, true)
}

fn parse_process_output_impl(output: &str, with_rss: bool) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for line in output.trim().lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // `PID VALUE [RSS] COMMAND rest-of-args`
        let mut parts = trimmed.split_whitespace();
        let (Some(pid), Some(value)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if !value.chars().all(|c| c.is_ascii_digit() || c == '.') {
            continue;
        }
        let rss = if with_rss {
            let Some(rss) = parts.next() else {
                continue;
            };
            if !rss.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            Some(rss.to_string())
        } else {
            None
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let rest: Vec<&str> = parts.collect();
        let path = rest.join(" ");
        let path = if path.is_empty() || path.starts_with('[') {
            "-".to_string()
        } else {
            path
        };
        let mut row = vec![pid.to_string(), value.to_string()];
        if let Some(rss) = rss {
            row.push(format_rss_kb(&rss));
        }
        row.push(name.to_string());
        row.push(path);
        rows.push(row);
    }
    rows
}

fn format_rss_kb(rss_kb: &str) -> String {
    let kb: f64 = rss_kb.parse().unwrap_or(0.0);
    let mb = kb / 1024.0;
    if mb >= 1024.0 {
        format!("{:.2}G", mb / 1024.0)
    } else {
        format!("{:.1}M", mb)
    }
}

/// Filter process rows by a case-insensitive substring of the program name,
/// executable path, or arguments (the parsed row's last two columns).
pub fn filter_process_rows<'a>(
    rows: &'a [Vec<String>],
    query: &str,
) -> Vec<&'a Vec<String>> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows.iter().collect();
    }
    rows.iter()
        .filter(|row| {
            row.iter()
                .rev()
                .take(2)
                .any(|field| field.to_lowercase().contains(&q))
        })
        .collect()
}

pub fn parse_disk_output(output: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for line in output.trim().lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Filesystem") {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        rows.push(vec![
            parts[0].to_string(),
            parts[1].to_string(),
            parts[2].to_string(),
            parts[3].to_string(),
            parts[4].to_string(),
            parts[5..].join(" "),
        ]);
    }
    rows
}

pub fn parse_history(output: &str) -> Vec<String> {
    let mut result = Vec::new();
    for line in output.trim().lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // zsh_history: ": 1234567890:0;command"
        if let Some(rest) = trimmed.strip_prefix(": ") {
            if let Some(idx) = rest.find(';') {
                result.push(rest[idx + 1..].to_string());
                continue;
            }
        }
        // bash history with line numbers: "  123  command"
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        if let (Some(num), Some(cmd)) = (parts.next(), parts.next()) {
            if num.chars().all(|c| c.is_ascii_digit()) && !cmd.trim().is_empty() {
                result.push(cmd.trim().to_string());
                continue;
            }
        }
        result.push(trimmed.to_string());
    }
    let keep = result.len().saturating_sub(200);
    result.split_off(keep)
}

pub fn show(ui: &mut Ui, app: &mut AppState) {
    let Some(mut state) = app.system_info.clone() else {
        return;
    };
    let screen = ui.ctx().input(|i| i.viewport_rect());
    ui.painter().rect_filled(
        screen,
        0,
        Color32::from_rgba_premultiplied(2, 6, 14, 184),
    );

    let width = MODAL_WIDTH.min(screen.width() - 40.0);
    let height = MODAL_HEIGHT.min(screen.height() - 60.0);
    let rect = Rect::from_center_size(screen.center(), Vec2::new(width, height));
    let painter = ui.painter().clone();
    painter.rect_filled(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        Color32::from_rgba_premultiplied(12, 19, 33, 245),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS_MD),
        Stroke::new(1.0, Color32::from_rgba_premultiplied(26, 41, 65, 46)),
        StrokeKind::Inside,
    );

    // ── Header ───────────────────────────────────────────────────────────────
    let header = Rect::from_min_size(rect.min, Vec2::new(width, 42.0));
    let title = match state.kind {
        SystemInfoKind::Cpu => "CPU 占用情况",
        SystemInfoKind::Memory => "内存占用情况",
        SystemInfoKind::Disk => "磁盘占用情况",
    };
    painter.text(
        Pos2::new(header.left() + 16.0, header.center().y),
        Align2::LEFT_CENTER,
        title,
        theme::f_sm(),
        theme::TEXT_PRIMARY,
    );

    // Refresh + close
    let close_rect = Rect::from_center_size(
        Pos2::new(header.right() - 20.0, header.center().y),
        Vec2::splat(24.0),
    );
    let refresh_rect = Rect::from_center_size(
        Pos2::new(header.right() - 50.0, header.center().y),
        Vec2::splat(24.0),
    );
    let r_close = ui.interact(close_rect, ui.id().with("sysinfo-close"), Sense::click());
    let r_refresh = ui.interact(refresh_rect, ui.id().with("sysinfo-refresh"), Sense::click());
    widgets::cross(
        &painter,
        close_rect.center(),
        10.0,
        if r_close.hovered() { theme::TEXT_PRIMARY } else { theme::TEXT_MUTED },
    );
    if state.loading {
        widgets::spinner(
            &painter,
            refresh_rect.center(),
            7.0,
            ui.input(|i| i.time) as f32,
            theme::TEXT_SECONDARY,
        );
    } else {
        crate::widgets::icon(
            &painter,
            refresh_rect.center(),
            14.0,
            crate::icons::ARROW_CLOCKWISE,
            if r_refresh.hovered() {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_SECONDARY
            },
        );
    }
    if r_close.clicked() {
        app.system_info = None;
        return;
    }
    if r_refresh.clicked() && !state.loading {
        let cmd = match state.kind {
            SystemInfoKind::Cpu => super::quick_actions::CPU_CMD,
            SystemInfoKind::Memory => super::quick_actions::MEM_CMD,
            SystemInfoKind::Disk => super::quick_actions::DISK_CMD,
        };
        if let Some(s) = app.system_info.as_mut() {
            s.loading = true;
            s.error = None;
        }
        let sid = state.session_id.clone();
        let request = app.mgr.request_id();
        app.mgr.query(request, &sid, cmd.to_string());
    }

    // ── Body ─────────────────────────────────────────────────────────────────
    let footer_height = if state.rows.is_empty() { 0.0 } else { 34.0 };
    let body = Rect::from_min_max(
        Pos2::new(rect.left(), header.bottom()),
        Pos2::new(rect.right(), rect.bottom() - footer_height),
    );

    if state.loading {
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(body));
        c.vertical_centered(|ui| {
            ui.add_space(body.height() * 0.4);
            widgets::loading_blocks(ui, ui.input(|i| i.time) as f32, 1.6);
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new("正在获取数据...")
                    .size(theme::TEXT_XS)
                    .color(theme::TEXT_SECONDARY),
            );
        });
        return;
    }
    if let Some(err) = &state.error {
        painter.text(
            body.center(),
            Align2::CENTER_CENTER,
            format!("获取失败: {err}"),
            theme::f_xs(),
            theme::ERROR,
        );
        return;
    }
    if state.rows.is_empty() {
        painter.text(
            body.center(),
            Align2::CENTER_CENTER,
            "暂无数据",
            theme::f_xs(),
            theme::TEXT_MUTED,
        );
        return;
    }

    let is_disk = state.kind == SystemInfoKind::Disk;
    let headers: Vec<&str> = match state.kind {
        SystemInfoKind::Disk => {
            vec!["文件系统", "总容量", "已用", "可用", "使用率", "挂载点"]
        }
        SystemInfoKind::Cpu => vec!["PID", "CPU%", "程序名称", "执行路径 / 参数"],
        SystemInfoKind::Memory => vec![
            "PID",
            "内存%",
            "实际占用",
            "程序名称",
            "执行路径 / 参数",
        ],
    };

    let row_height = 24.0;
    let header_height = 26.0;
    let search_band = if is_disk { 0.0 } else { 42.0 };
    let table_top = body.top() + 4.0 + search_band;

    if !is_disk {
        let search_rect = Rect::from_min_size(
            Pos2::new(body.left() + 8.0, body.top() + 6.0),
            Vec2::new(body.width() - 16.0, 30.0),
        );
        let mut search_ui = ui.new_child(egui::UiBuilder::new().max_rect(search_rect));
        let previous_search = state.search.clone();
        widgets::text_input_ext_with_hint_size(
            &mut search_ui,
            &mut state.search,
            "搜索程序名 / 执行路径 / 参数...",
            search_rect.width(),
            false,
            Some(crate::icons::MAGNIFYING_GLASS),
            theme::TEXT_XS - 1.0,
        );
        if state.search != previous_search {
            state.page = 0;
            if let Some(s) = app.system_info.as_mut() {
                s.search = state.search.clone();
                s.page = 0;
            }
        }
    }

    let filtered_rows = if is_disk {
        state.rows.iter().collect::<Vec<_>>()
    } else {
        filter_process_rows(&state.rows, &state.search)
    };

    let available_rows_h =
        (body.bottom() - 2.0 - (table_top + header_height)).max(0.0);
    let per_page =
        ((available_rows_h / row_height).floor() as usize).clamp(1, PAGE_SIZE);
    let total_pages = filtered_rows.len().div_ceil(per_page).max(1);
    let current = state.page.min(total_pages - 1);
    let start = current * per_page;
    let end = (start + per_page).min(filtered_rows.len());
    let page_rows = &filtered_rows[start..end];

    // Header row
    painter.rect_filled(
        Rect::from_min_size(
            Pos2::new(body.left() + 8.0, table_top),
            Vec2::new(body.width() - 16.0, header_height),
        ),
        CornerRadius::same(theme::RADIUS_XS),
        Color32::from_rgba_premultiplied(17, 28, 47, 242),
    );

    let col_count = headers.len();
    let table_width = body.width() - 16.0;
    let col_widths: Vec<f32> = match state.kind {
        SystemInfoKind::Disk => {
            vec![table_width / col_count as f32; col_count]
        }
        SystemInfoKind::Cpu => {
            [0.16, 0.16, 0.28, 0.40]
                .iter()
                .map(|f| table_width * f)
                .collect()
        }
        SystemInfoKind::Memory => {
            [0.11, 0.11, 0.16, 0.24, 0.38]
                .iter()
                .map(|f| table_width * f)
                .collect()
        }
    };
    let mut col_x = Vec::with_capacity(col_count);
    let mut acc = 0.0;
    for width in &col_widths {
        col_x.push(acc);
        acc += width;
    }
    for (i, h) in headers.iter().enumerate() {
        let x = body.left() + 8.0 + col_x[i] + 8.0;
        painter.text(
            Pos2::new(x, table_top + header_height * 0.5),
            Align2::LEFT_CENTER,
            *h,
            theme::font_sans(theme::TEXT_XS - 1.0),
            Color32::from_rgba_premultiplied(160, 185, 220, 179),
        );
    }

    // Rows
    let mut y = table_top + header_height;
    for (ri, row) in page_rows.iter().enumerate() {
        if y + row_height > body.bottom() - 2.0 {
            break;
        }
        let row_rect = Rect::from_min_size(
            Pos2::new(body.left() + 8.0, y),
            Vec2::new(body.width() - 16.0, row_height),
        );
        if ri % 2 == 1 {
            painter.rect_filled(
                row_rect,
                0,
                Color32::from_rgba_premultiplied(4, 4, 4, 8),
            );
        }
        painter.line_segment(
            [
                Pos2::new(row_rect.left(), row_rect.bottom()),
                Pos2::new(row_rect.right(), row_rect.bottom()),
            ],
            Stroke::new(1.0, Color32::from_rgba_premultiplied(4, 6, 13, 12)),
        );
        for (ci, cell) in row.iter().enumerate() {
            let cell_x = row_rect.left() + col_x[ci];
            let cell_w = col_widths[ci];
            let x = cell_x + 8.0;
            let color = if is_disk && ci == 4 {
                let pct: f32 = cell.trim_end_matches('%').parse().unwrap_or(0.0);
                if pct > 80.0 { theme::ERROR } else { theme::TEXT_SECONDARY }
            } else if ci < col_count - 1 {
                theme::TEXT_SECONDARY
            } else {
                theme::TEXT_PRIMARY
            };
            let font = if ci == col_count - 1 {
                theme::font_sans(theme::TEXT_XS - 1.0)
            } else {
                theme::font_mono(theme::TEXT_XS - 1.0)
            };
            let text = theme::truncate(&painter, cell, &font, cell_w - 14.0);
            painter.text(
                Pos2::new(x, row_rect.center().y),
                Align2::LEFT_CENTER,
                text,
                font,
                color,
            );
            if !is_disk && ci == col_count - 1 {
                let cell_rect = Rect::from_min_size(
                    Pos2::new(cell_x, row_rect.top()),
                    Vec2::new(cell_w, row_height),
                );
                let row_id = row.first().map(|s| s.as_str()).unwrap_or("");
                let resp = ui.interact(
                    cell_rect,
                    ui.id().with(("sysinfo-args", current, ri, row_id)),
                    Sense::hover(),
                );
                let mut tip = egui::Tooltip::for_enabled(&resp);
                let frame = egui::Frame::popup(ui.style())
                    .fill(theme::BG_CARD)
                    .stroke(Stroke::new(1.0, theme::BORDER))
                    .corner_radius(CornerRadius::same(theme::RADIUS_SM))
                    .inner_margin(egui::Margin::same(10));
                tip.popup = tip.popup.frame(frame);
                tip.show(|ui| {
                    ui.set_max_width(500.0);
                    ui.label(
                        egui::RichText::new("执行路径 / 参数")
                            .size(theme::TEXT_XS - 1.0)
                            .color(theme::TEXT_MUTED),
                    );
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(cell.as_str())
                                .font(theme::font_mono(theme::TEXT_XS))
                                .color(theme::TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                });
            }
        }
        y += row_height;
    }

    if page_rows.is_empty() {
        let empty_text = if !is_disk && !state.search.trim().is_empty() {
            "未找到匹配进程"
        } else {
            "暂无数据"
        };
        painter.text(
            Pos2::new(
                body.center().x,
                (table_top + header_height + body.bottom() - 2.0) * 0.5,
            ),
            Align2::CENTER_CENTER,
            empty_text,
            theme::f_xs(),
            theme::TEXT_MUTED,
        );
    }

    // ── Footer ───────────────────────────────────────────────────────────────
    let footer = Rect::from_min_size(
        Pos2::new(rect.left(), rect.bottom() - footer_height),
        Vec2::new(rect.width(), footer_height),
    );
    painter.line_segment(
        [
            Pos2::new(footer.left() + 8.0, footer.top()),
            Pos2::new(footer.right() - 8.0, footer.top()),
        ],
        Stroke::new(1.0, Color32::from_rgba_premultiplied(26, 41, 65, 46)),
    );
    let footer_text = if !is_disk && !state.search.trim().is_empty() {
        format!(
            "共 {} 条 · 匹配 {} 条 · 第 {} / {} 页",
            state.rows.len(),
            filtered_rows.len(),
            current + 1,
            total_pages
        )
    } else {
        format!(
            "共 {} 条 · 第 {} / {} 页",
            state.rows.len(),
            current + 1,
            total_pages
        )
    };
    painter.text(
        Pos2::new(footer.left() + 16.0, footer.center().y),
        Align2::LEFT_CENTER,
        footer_text,
        theme::f_xs(),
        theme::TEXT_MUTED,
    );

    let next_rect = Rect::from_center_size(
        Pos2::new(footer.right() - 20.0, footer.center().y),
        Vec2::splat(22.0),
    );
    let prev_rect = Rect::from_center_size(
        Pos2::new(footer.right() - 46.0, footer.center().y),
        Vec2::splat(22.0),
    );
    let r_next = ui.interact(next_rect, ui.id().with("sysinfo-next"), Sense::click());
    let r_prev = ui.interact(prev_rect, ui.id().with("sysinfo-prev"), Sense::click());
    widgets::chevron(
        &painter,
        prev_rect.center(),
        9.0,
        true,
        if current == 0 { theme::TEXT_MUTED } else if r_prev.hovered() { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY },
    );
    widgets::chevron(
        &painter,
        next_rect.center(),
        9.0,
        false,
        if current + 1 >= total_pages { theme::TEXT_MUTED } else if r_next.hovered() { theme::TEXT_PRIMARY } else { theme::TEXT_SECONDARY },
    );
    if r_prev.clicked() && current > 0 {
        if let Some(s) = app.system_info.as_mut() {
            s.page = current - 1;
        }
    }
    if r_next.clicked() && current + 1 < total_pages {
        if let Some(s) = app.system_info.as_mut() {
            s.page = current + 1;
        }
    }
}
