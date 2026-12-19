//! Bộ lập lịch Hẹn giờ gửi tin dùng chung cho cả 3 nền tảng (Zalo · LINE · Telegram):
//! - **Telegram Cloud (`schedule_date`)**: máy chủ Telegram tự phát đúng giờ ngay cả khi PC tắt.
//! - **Trạm Intel NUC 24/7 (`dpchat-vault`)**: máy chủ NUC tự phát đúng giờ cho LINE / Telegram khi PC tắt.
//! - **Cục bộ trên PC (mặc định & Zalo)**: bộ đếm nền 10 giây tự động gửi đúng giờ khi DPChat đang mở hoặc thu gọn khay.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{App, AsyncApp, Entity};
use serde::{Deserialize, Serialize};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};

use crate::api;
use crate::app::{chat_actions, line_actions, nuc_vault, spawn_bg, telegram_actions, AppStore};

const SCHEDULED_FILE: &str = "scheduled-messages.json";
static SCHEDULER_LOOP_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledMsg {
    pub id: String,
    /// `"zalo" | "line" | "telegram"`
    pub platform: String,
    pub target_id: String,
    pub target_name: String,
    pub text: String,
    pub send_at_ms: i64,
    /// `"local" | "nuc" | "telegram_cloud"`
    pub delivery: String,
    /// `"pending" | "sent" | "failed" | "cancelled"`
    pub status: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub nuc_job_id: String,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn store_path() -> Option<PathBuf> {
    zalo_app::default_data_dir()
        .ok()
        .map(|d| d.join(SCHEDULED_FILE))
}

pub fn load_scheduled_msgs() -> Vec<ScheduledMsg> {
    let Some(path) = store_path() else {
        return Vec::new();
    };
    let mut list: Vec<ScheduledMsg> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    list.sort_by_key(|m| m.send_at_ms);
    list
}

pub fn save_scheduled_msgs(items: &[ScheduledMsg]) -> Result<(), String> {
    let path =
        store_path().ok_or_else(|| "Không xác định được thư mục dữ liệu DPChat".to_string())?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let json = serde_json::to_string_pretty(items)
        .map_err(|e| format!("Lỗi tuần tự hoá scheduled-messages.json: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json).map_err(|e| format!("Lỗi ghi scheduled-messages.json: {e}"))?;
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path).map_err(|e| format!("Lỗi lưu scheduled-messages.json: {e}"))
}

pub fn preset_after_minutes(mins: i64) -> i64 {
    now_ms() + mins.max(1) * 60_000
}

pub fn preset_tomorrow_morning(hour: u8, min: u8) -> i64 {
    let now = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let next_day = now
        .date()
        .next_day()
        .unwrap_or_else(|| now.date());
    let t = Time::from_hms(hour, min, 0).unwrap_or(Time::MIDNIGHT);
    let dt = PrimitiveDateTime::new(next_day, t).assume_offset(now.offset());
    (dt.unix_timestamp_nanos() / 1_000_000) as i64
}

pub fn format_schedule_time(ts_ms: i64) -> String {
    let offset = OffsetDateTime::now_local()
        .map(|d| d.offset())
        .unwrap_or(time::UtcOffset::UTC);
    let dt = OffsetDateTime::from_unix_timestamp(ts_ms / 1000)
        .unwrap_or_else(|_| OffsetDateTime::UNIX_EPOCH)
        .to_offset(offset);
    format!(
        "{:02}:{:02} · {:02}/{:02}/{:04}",
        dt.hour(),
        dt.minute(),
        dt.day(),
        u8::from(dt.month()),
        dt.year()
    )
}

/// Phân tích chuỗi giờ hẹn linh hoạt:
/// - `+15p` / `+15m` / `+2h` (sau N phút hoặc giờ)
/// - `HH:MM` (hôm nay lúc HH:MM; nếu đã qua giờ đó thì tự đẩy sang ngày mai)
/// - `DD/MM HH:MM` hoặc `DD/MM/YYYY HH:MM`
pub fn parse_schedule_input(raw: &str, reference_ms: i64) -> Result<i64, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("Vui lòng nhập thời gian hẹn (ví dụ: 08:30, +30p, 25/12 09:00)".into());
    }
    let low = s.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix('+') {
        if let Some(num) = rest.strip_suffix('p').or_else(|| rest.strip_suffix('m')) {
            let mins: i64 = num
                .trim()
                .parse()
                .map_err(|_| "Số phút sau '+' không hợp lệ (ví dụ +15p)".to_string())?;
            if mins <= 0 || mins > 60 * 24 * 365 {
                return Err("Khoảng phút hẹn giờ phải từ 1 phút trở lên".into());
            }
            return Ok(reference_ms + mins * 60_000);
        }
        if let Some(num) = rest.strip_suffix('h') {
            let hrs: i64 = num
                .trim()
                .parse()
                .map_err(|_| "Số giờ sau '+' không hợp lệ (ví dụ +2h)".to_string())?;
            if hrs <= 0 || hrs > 24 * 365 {
                return Err("Khoảng giờ hẹn phải từ 1 giờ trở lên".into());
            }
            return Ok(reference_ms + hrs * 3_600_000);
        }
    }

    let now_local = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let offset = now_local.offset();
    let ref_dt = OffsetDateTime::from_unix_timestamp(reference_ms / 1000)
        .unwrap_or(now_local)
        .to_offset(offset);

    let parse_hm = |hm: &str| -> Result<(u8, u8), String> {
        let (hh, mm) = hm
            .split_once(':')
            .ok_or_else(|| "Định dạng giờ cần có dấu ':' (ví dụ 08:30)".to_string())?;
        let h: u8 = hh.trim().parse().map_err(|_| "Giờ không hợp lệ (00..23)".to_string())?;
        let m: u8 = mm.trim().parse().map_err(|_| "Phút không hợp lệ (00..59)".to_string())?;
        if h > 23 || m > 59 {
            return Err("Giờ phải trong khoảng 00:00 đến 23:59".into());
        }
        Ok((h, m))
    };

    if !s.contains(' ') {
        let (h, m) = parse_hm(s)?;
        let t = Time::from_hms(h, m, 0).map_err(|_| "Giờ không hợp lệ".to_string())?;
        let mut dt = PrimitiveDateTime::new(ref_dt.date(), t).assume_offset(offset);
        let mut ts = (dt.unix_timestamp_nanos() / 1_000_000) as i64;
        if ts <= reference_ms + 15_000 {
            if let Some(next) = ref_dt.date().next_day() {
                dt = PrimitiveDateTime::new(next, t).assume_offset(offset);
                ts = (dt.unix_timestamp_nanos() / 1_000_000) as i64;
            }
        }
        return Ok(ts);
    }

    let mut parts = s.split_whitespace();
    let p1 = parts.next().unwrap_or("");
    let p2 = parts.next().unwrap_or("");
    let (date_str, time_str) = if p1.contains(':') { (p2, p1) } else { (p1, p2) };
    let (h, m) = parse_hm(time_str)?;
    let dparts: Vec<&str> = date_str.split('/').collect();
    if dparts.len() < 2 || dparts.len() > 3 {
        return Err("Định dạng ngày cần dạng DD/MM HH:MM hoặc DD/MM/YYYY HH:MM".into());
    }
    let day: u8 = dparts[0]
        .parse()
        .map_err(|_| "Ngày không hợp lệ".to_string())?;
    let month_u8: u8 = dparts[1]
        .parse()
        .map_err(|_| "Tháng không hợp lệ".to_string())?;
    let year: i32 = if dparts.len() == 3 {
        let y: i32 = dparts[2]
            .parse()
            .map_err(|_| "Năm không hợp lệ".to_string())?;
        if y < 100 { 2000 + y } else { y }
    } else {
        ref_dt.year()
    };
    let month = Month::try_from(month_u8).map_err(|_| "Tháng phải từ 1 đến 12".to_string())?;
    let date = Date::from_calendar_date(year, month, day)
        .map_err(|_| "Ngày tháng không tồn tại trong lịch".to_string())?;
    let t = Time::from_hms(h, m, 0).map_err(|_| "Giờ không hợp lệ".to_string())?;
    let dt = PrimitiveDateTime::new(date, t).assume_offset(offset);
    let ts = (dt.unix_timestamp_nanos() / 1_000_000) as i64;
    if ts <= reference_ms + 10_000 {
        return Err("Thời điểm hẹn giờ phải ở trong tương lai".into());
    }
    Ok(ts)
}

pub fn open_schedule_modal(
    store: Entity<AppStore>,
    platform: &str,
    target_id: String,
    target_name: String,
    initial_text: String,
    cx: &mut App,
) {
    store.update(cx, |s, cx| {
        s.schedule_modal = Some((platform.to_string(), target_id, target_name));
        s.schedule_modal_draft = initial_text;
        cx.notify();
    });
}

pub fn close_schedule_modal(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.schedule_modal = None;
        s.schedule_modal_draft.clear();
        cx.notify();
    });
}

/// Tạo lịch hẹn gửi tin cho Zalo / LINE / Telegram (hỗ trợ Telegram Cloud & Trạm NUC 24/7).
pub fn submit_schedule(
    store: Entity<AppStore>,
    text: String,
    send_at_ms: i64,
    use_remote_247: bool,
    cx: &mut App,
) {
    let clean = text.trim().to_string();
    if clean.is_empty() {
        store.update(cx, |s, cx| {
            s.show_toast("Vui lòng nhập nội dung tin nhắn cần hẹn giờ", true, cx);
        });
        return;
    }
    if send_at_ms <= now_ms() + 10_000 {
        store.update(cx, |s, cx| {
            s.show_toast("Thời điểm hẹn giờ phải lớn hơn hiện tại ít nhất 15 giây", true, cx);
        });
        return;
    }
    let (target_opt, cfg) = {
        let s = store.read(cx);
        (s.schedule_modal.clone(), s.shell_settings.clone())
    };
    let Some((platform, target_id, target_name)) = target_opt else {
        return;
    };

    let id = format!("sch_{}", now_ms());
    let when_label = format_schedule_time(send_at_ms);

    // Nhánh 1: Telegram Cloud (`schedule_date`) — chạy 24/7 ngay trên máy chủ Telegram!
    if platform == "telegram" && use_remote_247 {
        if let Ok(pid) = target_id.parse::<i64>() {
            let text_bg = clean.clone();
            let store_bg = store.clone();
            store.update(cx, |s, cx| {
                s.schedule_modal = None;
                s.schedule_modal_draft.clear();
                s.show_toast("Đang gửi lịch hẹn lên Telegram Cloud…", false, cx);
                cx.notify();
            });
            cx.spawn(async move |cx: &mut AsyncApp| {
                let res = spawn_bg(async move {
                    telegram_actions::tg_core()
                        .send_text_message_scheduled(pid, &text_bg, None, send_at_ms / 1000)
                        .await
                })
                .await;
                let _ = cx.update(|cx| {
                    store_bg.update(cx, |s, cx| {
                        match res {
                            Ok(Ok(_)) => {
                                s.scheduled_msgs.push(ScheduledMsg {
                                    id,
                                    platform,
                                    target_id,
                                    target_name: target_name.clone(),
                                    text: clean,
                                    send_at_ms,
                                    delivery: "telegram_cloud".into(),
                                    status: "pending".into(),
                                    error: String::new(),
                                    nuc_job_id: String::new(),
                                });
                                s.scheduled_msgs.sort_by_key(|m| m.send_at_ms);
                                let _ = save_scheduled_msgs(&s.scheduled_msgs);
                                s.show_toast(
                                    format!("Đã đặt lịch trên Telegram Cloud lúc {when_label} (chạy cả khi tắt PC)"),
                                    false,
                                    cx,
                                );
                            }
                            Ok(Err(err)) => s.show_toast(err, true, cx),
                            Err(e) => s.show_toast(format!("Lỗi hẹn giờ Telegram: {e}"), true, cx),
                        }
                        cx.notify();
                    });
                });
            })
            .detach();
            return;
        }
    }

    // Nhánh 2: LINE qua Trạm Intel NUC 24/7 (tự động fallback về cục bộ nếu NUC đang tắt/chưa cấu hình)
    if platform == "line" && use_remote_247 {
        let tid_bg = target_id.clone();
        let tname_bg = target_name.clone();
        let text_bg = clean.clone();
        let store_bg = store.clone();
        store.update(cx, |s, cx| {
            s.schedule_modal = None;
            s.schedule_modal_draft.clear();
            s.show_toast("Đang gửi lịch hẹn LINE tới Trạm Intel NUC 24/7…", false, cx);
            cx.notify();
        });
        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = spawn_bg(async move {
                nuc_vault::add_scheduled_job_bg(&cfg, "line", &tid_bg, &tname_bg, &text_bg, send_at_ms)
                    .await
            })
            .await;
            let _ = cx.update(|cx| {
                store_bg.update(cx, |s, cx| {
                    let (delivery, nuc_id, toast) = match res {
                        Ok(Ok(job_id)) => (
                            "nuc".to_string(),
                            job_id,
                            format!("Đã đặt lịch trên Trạm NUC 24/7 lúc {when_label} (chạy cả khi tắt PC)"),
                        ),
                        _ => (
                            "local".to_string(),
                            String::new(),
                            format!("Chưa kết nối NUC — đã lưu lịch hẹn cục bộ lúc {when_label}"),
                        ),
                    };
                    s.scheduled_msgs.push(ScheduledMsg {
                        id,
                        platform,
                        target_id,
                        target_name,
                        text: clean,
                        send_at_ms,
                        delivery,
                        status: "pending".into(),
                        error: String::new(),
                        nuc_job_id: nuc_id,
                    });
                    s.scheduled_msgs.sort_by_key(|m| m.send_at_ms);
                    let _ = save_scheduled_msgs(&s.scheduled_msgs);
                    s.show_toast(toast, false, cx);
                    cx.notify();
                });
            });
        })
        .detach();
        return;
    }

    // Nhánh 3: Hẹn giờ cục bộ trên PC (Zalo, hoặc LINE/Telegram khi không chọn 24/7)
    store.update(cx, |s, cx| {
        s.schedule_modal = None;
        s.schedule_modal_draft.clear();
        s.scheduled_msgs.push(ScheduledMsg {
            id,
            platform,
            target_id,
            target_name,
            text: clean,
            send_at_ms,
            delivery: "local".into(),
            status: "pending".into(),
            error: String::new(),
            nuc_job_id: String::new(),
        });
        s.scheduled_msgs.sort_by_key(|m| m.send_at_ms);
        let _ = save_scheduled_msgs(&s.scheduled_msgs);
        s.show_toast(format!("Đã hẹn giờ gửi tin lúc {when_label}"), false, cx);
        cx.notify();
    });
}

pub fn cancel_scheduled_msg(store: Entity<AppStore>, id: String, cx: &mut App) {
    let (nuc_id_opt, cfg) = store.update(cx, |s, cx| {
        let mut nuc_id = None;
        for m in &mut s.scheduled_msgs {
            if m.id == id && m.status == "pending" {
                m.status = "cancelled".into();
                if !m.nuc_job_id.is_empty() {
                    nuc_id = Some(m.nuc_job_id.clone());
                }
            }
        }
        let _ = save_scheduled_msgs(&s.scheduled_msgs);
        s.show_toast("Đã huỷ lịch hẹn gửi tin", false, cx);
        cx.notify();
        (nuc_id, s.shell_settings.clone())
    });
    if let Some(job_id) = nuc_id_opt {
        spawn_bg(async move {
            let _ = nuc_vault::cancel_scheduled_job_bg(&cfg, &job_id).await;
        });
    }
}

/// Xoá bớt các mục đã gửi / đã huỷ khỏi danh sách hiển thị.
pub fn clear_finished_scheduled(store: Entity<AppStore>, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.scheduled_msgs.retain(|m| m.status == "pending");
        let _ = save_scheduled_msgs(&s.scheduled_msgs);
        cx.notify();
    });
}

/// Vòng lặp nền duy nhất kiểm tra mỗi 10 giây và tự động gửi các tin hẹn giờ cục bộ đến hạn.
pub fn start_scheduler_loop(store: Entity<AppStore>, cx: &mut App) {
    if SCHEDULER_LOOP_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor()
                .timer(Duration::from_secs(10))
                .await;
            let now = now_ms();
            let due_list: Vec<ScheduledMsg> = cx.update(|cx| {
                store.update(cx, |s, cx| {
                    let mut due = Vec::new();
                    let mut changed = false;
                    for m in &mut s.scheduled_msgs {
                        if m.status != "pending" {
                            continue;
                        }
                        if m.delivery == "local" && m.send_at_ms <= now {
                            m.status = "sending".into();
                            due.push(m.clone());
                            changed = true;
                        } else if m.delivery != "local" && m.send_at_ms + 30_000 <= now {
                            // Tin đã giao Telegram Cloud / NUC 24/7 sau mốc hẹn 30s coi như đã đến giờ phát
                            m.status = "sent".into();
                            changed = true;
                        }
                    }
                    if changed {
                        let _ = save_scheduled_msgs(&s.scheduled_msgs);
                        cx.notify();
                    }
                    due
                })
            });

            for job in due_list {
                let plat = job.platform.clone();
                let tid = job.target_id.clone();
                let txt = job.text.clone();
                let res = spawn_bg(async move {
                    match plat.as_str() {
                        "zalo" => api::send_text(&tid, &txt).await.map(|_| ()),
                        "line" => line_actions::line_core()
                            .send_text(&tid, &txt)
                            .await
                            .map(|_| ()),
                        "telegram" => match tid.parse::<i64>() {
                            Ok(pid) => telegram_actions::tg_core()
                                .send_text_message(pid, &txt, None)
                                .await
                                .map(|_| ()),
                            Err(_) => Err("peer_id Telegram không hợp lệ".into()),
                        },
                        other => Err(format!("Nền tảng không hợp lệ: {other}")),
                    }
                })
                .await;

                let (ok, err_str) = match res {
                    Ok(Ok(())) => (true, String::new()),
                    Ok(Err(e)) => (false, e),
                    Err(e) => (false, format!("Lỗi luồng gửi tin hẹn giờ: {e}")),
                };

                let job_id = job.id.clone();
                let job_plat = job.platform.clone();
                let job_tid = job.target_id.clone();
                let job_name = job.target_name.clone();
                let store_done = store.clone();
                let _ = cx.update(|cx| {
                    let mut reload_zalo_tid: Option<String> = None;
                    let mut reload_line_cid: Option<String> = None;
                    let mut reload_tg_pid: Option<i64> = None;
                    store_done.update(cx, |s, cx| {
                        for m in &mut s.scheduled_msgs {
                            if m.id == job_id {
                                m.status = if ok { "sent".into() } else { "failed".into() };
                                m.error = err_str.clone();
                            }
                        }
                        let _ = save_scheduled_msgs(&s.scheduled_msgs);
                        if ok {
                            s.show_toast(
                                format!("Đã tự động gửi tin hẹn giờ tới {job_name}"),
                                false,
                                cx,
                            );
                            if job_plat == "zalo" && s.active.as_deref() == Some(job_tid.as_str()) {
                                reload_zalo_tid = Some(job_tid.clone());
                            } else if job_plat == "line"
                                && s.line_active_chat.as_deref() == Some(job_tid.as_str())
                            {
                                reload_line_cid = Some(job_tid.clone());
                            } else if job_plat == "telegram" {
                                if let Ok(pid) = job_tid.parse::<i64>() {
                                    if s.tg_active_peer == Some(pid) {
                                        reload_tg_pid = Some(pid);
                                    }
                                }
                            }
                        } else {
                            s.show_toast(
                                format!("Gửi tin hẹn giờ tới {job_name} lỗi: {err_str}"),
                                true,
                                cx,
                            );
                        }
                        cx.notify();
                    });
                    if let Some(tid) = reload_zalo_tid {
                        let st_r = store_done.clone();
                        cx.spawn(async move |cx: &mut AsyncApp| {
                            chat_actions::reload_chat_async(st_r, tid, cx).await;
                        })
                        .detach();
                    }
                    if let Some(cid) = reload_line_cid {
                        line_actions::line_select_chat(store_done.clone(), cid, cx);
                    }
                    if let Some(pid) = reload_tg_pid {
                        let msgs = telegram_actions::tg_core().db.messages_for(pid, 80);
                        store_done.update(cx, |s, cx| {
                            if s.tg_active_peer == Some(pid) {
                                s.tg_messages = msgs;
                                cx.notify();
                            }
                        });
                    }
                });
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_parser_handles_relative_and_absolute_formats() {
        let base_ms = 1_766_050_000_000i64; // mốc tương lai cố định
        assert_eq!(parse_schedule_input("+15p", base_ms).unwrap(), base_ms + 15 * 60_000);
        assert_eq!(parse_schedule_input("+2h", base_ms).unwrap(), base_ms + 2 * 3_600_000);
        let future_abs = parse_schedule_input("31/12/2099 09:30", base_ms).unwrap();
        assert!(future_abs > base_ms);
        assert!(format_schedule_time(future_abs).contains("31/12/2099"));
        assert!(parse_schedule_input("abc", base_ms).is_err());
    }
}
