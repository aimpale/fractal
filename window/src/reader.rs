//! Bounded, read-only viewing of one durable message through history.page.
//!
//! A wire page and a displayed range have separate boundaries. The UI must
//! repaint after every navigation method, even when no new request is returned.
//! No method sends a command, changes authority, or treats a read as a Prompt.

use fractal_execution::presentation::{encoded_len, Cursor, HistoryFragment, HistoryPage};
use serde_json::{json, Value};
use std::collections::VecDeque;

pub const DISPLAY_BYTES: usize = 16 * 1024;
pub const WIRE_BYTES: usize = 256 * 1024;
pub const PREVIOUS_ANCHORS: usize = 64;
const OWNED_REQUESTS: usize = 64;
const ID_BYTES: usize = 32 * 1024;
const REQUEST_ID_BYTES: usize = 512;

#[derive(Clone, Copy, Debug)]
enum Landing { First, Last, Restart }

#[derive(Clone, Debug)]
pub struct ReadRequest {
    pub session_id: String,
    pub payload: Value,
    pub generation: u64,
    pub index: usize,
    token: u64,
    offset: usize,
    via_cursor: bool,
    landing: Landing,
}

#[derive(Debug)]
struct Ticket {
    id: String,
    generation: u64,
    offset: usize,
    via_cursor: bool,
    landing: Landing,
}

#[derive(Debug)]
struct Header {
    id: String,
    sha: String,
    role: String,
    author: String,
    total: usize,
}

#[derive(Debug)]
struct Buffer {
    start: usize,
    body: String,
    display_start: usize,
    display_end: usize,
}

#[derive(Debug)]
struct Loaded {
    header: Header,
    buffer: Buffer,
    conversation_end: bool,
}

#[derive(Debug)]
pub struct BodyReader {
    session: Option<String>,
    index: usize,
    generation: u64,
    token: u64,
    planned: Option<u64>,
    ticket: Option<Ticket>,
    owned: VecDeque<String>,
    header: Option<Header>,
    buffer: Option<Buffer>,
    anchors: VecDeque<usize>,
    conversation_end: bool,
    absent: bool,
    note: String,
}

impl Default for BodyReader { fn default() -> Self { Self::new() } }

impl BodyReader {
    pub fn new() -> Self {
        Self {
            session: None, index: 0, generation: 0, token: 0,
            planned: None, ticket: None,
            owned: VecDeque::with_capacity(OWNED_REQUESTS),
            header: None, buffer: None,
            anchors: VecDeque::with_capacity(PREVIOUS_ANCHORS),
            conversation_end: false, absent: false, note: String::new(),
        }
    }

    pub fn open(&mut self, session_id: &str, index: usize) -> Result<ReadRequest, String> {
        if session_id.is_empty() || session_id.len() > ID_BYTES {
            return Err("Для чтения нужна точная ограниченная session identity".into());
        }
        self.session = Some(session_id.to_string());
        self.index = index;
        self.clear_content();
        Ok(self.request(None, Landing::First))
    }

    pub fn close(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.session = None;
        self.planned = None;
        self.ticket = None;
        self.clear_content();
        self.note.clear();
        // A bounded set of old IDs remains only to discard late read replies.
    }

    /// Bind only after the caller has successfully queued this exact read.
    pub fn bind(&mut self, request_id: String, request: ReadRequest) -> Result<(), String> {
        if request_id.is_empty() || request_id.len() > REQUEST_ID_BYTES {
            return Err("Некорректная read request identity".into());
        }
        if self.owns_request(&request_id) {
            return Err("Read request identity уже использована".into());
        }
        if self.session.as_deref() != Some(request.session_id.as_str())
            || self.index != request.index || self.generation != request.generation
            || self.planned != Some(request.token)
        {
            return Err("Запрос относится к прежнему поколению просмотра".into());
        }
        self.planned = None;
        if self.owned.len() == OWNED_REQUESTS { self.owned.pop_front(); }
        self.owned.push_back(request_id.clone());
        self.ticket = Some(Ticket {
            id: request_id, generation: request.generation,
            offset: request.offset, via_cursor: request.via_cursor,
            landing: request.landing,
        });
        Ok(())
    }

    /// Enqueue failure happens before bind; it must not leave a permanent busy view.
    pub fn queue_failed(&mut self, request: &ReadRequest, message: &str) {
        if self.generation == request.generation && self.planned == Some(request.token) {
            self.planned = None;
            self.set_note(format!("Чтение не поставлено в очередь: {}. Можно повторить чтение.", limited(message, 384)));
        }
    }

    /// Unknown, cancelled and old generation replies have no consumer effect.
    pub fn accept(&mut self, request_id: &str, result: &Value) -> Result<(), String> {
        if !self.matches_request(request_id) { return Ok(()); }
        let ticket = self.ticket.take().expect("matching ticket");
        if ticket.generation != self.generation || self.session.is_none() { return Ok(()); }
        let parsed = self.decode_page(result, &ticket);
        match parsed {
            Ok(None) => {
                self.clear_content();
                self.absent = true;
                self.conversation_end = true;
                self.set_note("Такого сообщения нет: достигнут конец разговора. Предыдущие сообщения доступны.".into());
                Ok(())
            }
            Ok(Some(mut loaded)) => {
                if matches!(ticket.landing, Landing::Last) {
                    let last = last_chunk_start(&loaded.buffer.body);
                    loaded.buffer.display_start = last;
                    loaded.buffer.display_end = loaded.buffer.body.len();
                }
                self.header = Some(loaded.header);
                self.buffer = Some(loaded.buffer);
                self.conversation_end = loaded.conversation_end;
                self.absent = false;
                if matches!(ticket.landing, Landing::Restart) {
                    self.set_note("Предыдущие точки ограничены. Открыто начало этого сообщения; дальше можно читать последовательно.".into());
                } else {
                    self.refresh_note();
                }
                Ok(())
            }
            Err(error) => {
                self.clear_content();
                self.set_note(format!("{error}. Диапазоны не склеены; повторите чтение с начала сообщения."));
                Err(error)
            }
        }
    }

    pub fn fail(&mut self, request_id: &str, code: &str, message: &str) {
        if !self.matches_request(request_id) { return; }
        self.ticket = None;
        self.planned = None;
        if matches!(code, "stale_cursor" | "not_found") { self.clear_content(); }
        self.set_note(format!("Чтение не завершено ({}): {}. Повторяется только чтение.", limited(code, 64), limited(message, 384)));
    }

    pub fn retry(&mut self) -> Option<ReadRequest> {
        self.session.as_ref()?;
        self.clear_content();
        Some(self.request(None, Landing::First))
    }

    /// None can mean a successful local display advance. The UI must repaint.
    pub fn next_range(&mut self) -> Option<ReadRequest> {
        if self.inflight() { return None; }
        let buffer = self.buffer.as_mut()?;
        if buffer.display_end < buffer.body.len() {
            buffer.display_start = buffer.display_end;
            buffer.display_end = chunk_end(&buffer.body, buffer.display_start);
            self.refresh_note();
            return None;
        }
        let header = self.header.as_ref()?;
        let end = buffer.start.checked_add(buffer.body.len())?;
        if end >= header.total { return None; }
        let old_start = buffer.start;
        let cursor = self.cursor(end)?;
        if self.anchors.back().copied() != Some(old_start) {
            if self.anchors.len() == PREVIOUS_ANCHORS { self.anchors.pop_front(); }
            self.anchors.push_back(old_start);
        }
        Some(self.request(Some(cursor), Landing::First))
    }

    pub fn previous_range(&mut self) -> Option<ReadRequest> {
        if self.inflight() { return None; }
        let buffer = self.buffer.as_mut()?;
        if buffer.display_start > 0 {
            let end = buffer.display_start;
            buffer.display_start = previous_chunk_start(&buffer.body, end);
            buffer.display_end = end;
            self.refresh_note();
            return None;
        }
        let page_start = buffer.start;
        if let Some(offset) = self.anchors.pop_back() {
            let cursor = self.cursor(offset)?;
            return Some(self.request(Some(cursor), Landing::Last));
        }
        if page_start > 0 {
            self.anchors.clear();
            return Some(self.request(None, Landing::Restart));
        }
        None
    }

    pub fn next_message(&mut self) -> Option<ReadRequest> {
        if !self.can_next_message() { return None; }
        self.index = self.index.checked_add(1)?;
        self.clear_content();
        Some(self.request(None, Landing::First))
    }

    pub fn previous_message(&mut self) -> Option<ReadRequest> {
        if !self.can_previous_message() { return None; }
        self.index -= 1;
        self.clear_content();
        Some(self.request(None, Landing::First))
    }

    pub fn is_open(&self) -> bool { self.session.is_some() }
    pub fn session_id(&self) -> Option<&str> { self.session.as_deref() }
    pub fn index(&self) -> usize { self.index }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn inflight(&self) -> bool { self.ticket.is_some() || self.planned.is_some() }
    pub fn owns_request(&self, id: &str) -> bool { self.owned.iter().any(|owned| owned == id) }
    pub fn matches_request(&self, id: &str) -> bool { self.ticket.as_ref().is_some_and(|ticket| ticket.id == id) }
    pub fn anchor_count(&self) -> usize { self.anchors.len() }
    pub fn conversation_end(&self) -> bool { self.conversation_end }
    pub fn note(&self) -> &str { &self.note }
    pub fn byte_offset(&self) -> usize { self.buffer.as_ref().map(|buffer| buffer.start + buffer.display_start).unwrap_or(0) }
    pub fn text(&self) -> &str {
        self.buffer.as_ref().map(|buffer| &buffer.body[buffer.display_start..buffer.display_end]).unwrap_or("")
    }
    pub fn can_next(&self) -> bool {
        if self.inflight() { return false; }
        match (&self.buffer, &self.header) {
            (Some(buffer), Some(header)) => buffer.display_end < buffer.body.len()
                || buffer.start.saturating_add(buffer.body.len()) < header.total,
            _ => false,
        }
    }
    pub fn can_previous(&self) -> bool {
        !self.inflight() && self.buffer.as_ref().is_some_and(|buffer| buffer.display_start > 0 || buffer.start > 0 || !self.anchors.is_empty())
    }
    pub fn can_next_message(&self) -> bool { self.is_open() && !self.inflight() && !self.conversation_end && self.index < usize::MAX }
    pub fn can_previous_message(&self) -> bool { self.is_open() && !self.inflight() && self.index > 0 }

    pub fn title(&self) -> String {
        let number = self.index.saturating_add(1);
        match (&self.header, &self.buffer) {
            (Some(header), Some(buffer)) => format!(
                "Сообщение {number} · {}{} · {}–{} из {} байт{}",
                header.role,
                if header.author.is_empty() { String::new() } else { format!(" · {}", limited(&header.author, 160)) },
                buffer.start + buffer.display_start,
                buffer.start + buffer.display_end,
                header.total,
                if self.conversation_end { " · последнее сообщение" } else { "" }
            ),
            _ if self.absent => format!("Сообщение {number} · конец разговора"),
            _ => format!("Сообщение {number} · чтение"),
        }
    }

    /// Retained payload bytes, not an allocator/RSS measurement. One page's body
    /// and selected header plus bounded IDs/offset anchors; never an archive.
    pub fn storage_bytes(&self) -> usize {
        self.session.as_ref().map(String::len).unwrap_or(0)
            + self.buffer.as_ref().map(|buffer| buffer.body.len()).unwrap_or(0)
            + self.header.as_ref().map(|header| header.id.len() + header.sha.len() + header.role.len() + header.author.len()).unwrap_or(0)
            + self.anchors.len() * std::mem::size_of::<usize>()
            + self.owned.iter().map(String::len).sum::<usize>()
            + self.ticket.as_ref().map(|ticket| ticket.id.len()).unwrap_or(0)
            + self.note.len()
    }

    fn request(&mut self, cursor: Option<Cursor>, landing: Landing) -> ReadRequest {
        self.generation = self.generation.wrapping_add(1);
        self.token = self.token.wrapping_add(1);
        self.ticket = None;
        self.planned = Some(self.token);
        let offset = cursor.as_ref().map(|cursor| cursor.offset).unwrap_or(0);
        let via_cursor = cursor.is_some();
        let payload = match cursor {
            Some(cursor) => json!({"cursor": cursor}),
            None => json!({"start_index": self.index}),
        };
        self.set_note("Читается выбранный диапазон сообщения.".into());
        ReadRequest {
            session_id: self.session.clone().expect("open reader"),
            payload, generation: self.generation, index: self.index,
            token: self.token, offset, via_cursor, landing,
        }
    }

    fn cursor(&self, offset: usize) -> Option<Cursor> {
        let header = self.header.as_ref()?;
        Some(Cursor { index: self.index, offset, message_id: header.id.clone(), body_sha256: header.sha.clone() })
    }

    fn clear_content(&mut self) {
        self.header = None;
        self.buffer = None;
        self.anchors.clear();
        self.conversation_end = false;
        self.absent = false;
    }

    fn refresh_note(&mut self) {
        let at_end = match (&self.header, &self.buffer) {
            (Some(header), Some(buffer)) => buffer.start + buffer.display_end == header.total,
            _ => false,
        };
        self.set_note(if at_end {
            if self.conversation_end { "Конец этого сообщения; это последнее сообщение разговора." }
            else { "Конец этого сообщения. Следующее сообщение открывается отдельно." }
        } else { "Показан диапазон тела. Дальше — следующий диапазон этого же сообщения." }.into());
    }

    fn set_note(&mut self, note: String) { self.note = limited(&note, 640); }

    fn decode_page(&self, result: &Value, ticket: &Ticket) -> Result<Option<Loaded>, String> {
        encoded_len(result, WIRE_BYTES).map_err(|_| "Страница превышает ограничение 256 KiB".to_string())?;
        let page: HistoryPage = serde_json::from_value(result.clone()).map_err(|_| "Некорректная history.page".to_string())?;
        if Some(page.session_id.as_str()) != self.session.as_deref() { return Err("Ответ другой сессии".into()); }
        if page.complete == page.next.is_some() { return Err("Несогласованные complete/next страницы".into()); }
        let selected: Vec<&HistoryFragment> = page.fragments.iter().filter(|fragment| fragment.index == self.index).collect();
        if selected.is_empty() {
            if page.fragments.is_empty() && page.complete && !ticket.via_cursor && ticket.offset == 0 { return Ok(None); }
            return Err("Страница не содержит выбранное сообщение".into());
        }
        let first = selected[0];
        if first.message_id.is_empty() || first.message_id.len() > ID_BYTES
            || first.body_sha256.len() != 64 || !first.body_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        { return Err("Некорректная identity/hash сообщения".into()); }
        if ticket.via_cursor {
            let Some(header) = &self.header else { return Err("Курсор без исходной identity".into()); };
            if first.message_id != header.id || first.body_sha256 != header.sha || first.body_total_bytes != header.total {
                return Err("Тело сообщения изменилось".into());
            }
        }
        let mut offset = ticket.offset;
        let mut size = 0usize;
        for fragment in &selected {
            if fragment.message_id != first.message_id || fragment.body_sha256 != first.body_sha256
                || fragment.body_total_bytes != first.body_total_bytes || fragment.body_offset != offset
            { return Err("Несовместимые или несмежные фрагменты сообщения".into()); }
            let end = offset.checked_add(fragment.body.len()).ok_or("Переполнение смещения тела")?;
            if end > first.body_total_bytes || fragment.message_complete != (end == first.body_total_bytes) {
                return Err("Некорректная граница фрагмента".into());
            }
            size = size.checked_add(fragment.body.len()).ok_or("Переполнение размера страницы")?;
            if size > WIRE_BYTES || (end == offset && !fragment.message_complete) {
                return Err("Страница не продвинула чтение в пределах бюджета".into());
            }
            offset = end;
        }
        let mut body = String::with_capacity(size);
        for fragment in &selected { body.push_str(&fragment.body); }
        let end = chunk_end(&body, 0);
        let conversation_end = page.complete && page.fragments.last().is_some_and(|fragment| fragment.index == self.index)
            && offset == first.body_total_bytes;
        Ok(Some(Loaded {
            header: Header { id: first.message_id.clone(), sha: first.body_sha256.clone(), role: first.role.clone(), author: first.author.clone(), total: first.body_total_bytes },
            buffer: Buffer { start: ticket.offset, body, display_start: 0, display_end: end },
            conversation_end,
        }))
    }
}

fn chunk_end(text: &str, start: usize) -> usize {
    let mut end = start.saturating_add(DISPLAY_BYTES).min(text.len());
    while !text.is_char_boundary(end) { end -= 1; }
    end
}

fn previous_chunk_start(text: &str, end: usize) -> usize {
    let mut start = 0;
    loop {
        let next = chunk_end(text, start);
        if next >= end || next == start { return start; }
        start = next;
    }
}

fn last_chunk_start(text: &str) -> usize { previous_chunk_start(text, text.len()) }

fn limited(text: &str, chars: usize) -> String {
    let mut values = text.chars();
    let mut output: String = values.by_ref().take(chars).collect();
    if values.next().is_some() { output.push('…'); }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use fractal_execution::model::{AppState, ChatMessage};
    use fractal_execution::protocol::{CommandEnvelope, PROTOCOL};

    fn fixture(messages: Vec<(&str, String)>) -> (AppState, String) {
        let mut state = AppState::fresh();
        let session = state.new_unbound_session("codex");
        state.session_mut(&session).unwrap().messages = messages.into_iter().enumerate().map(|(index, (role, body))| ChatMessage {
            id: format!("message-{index}"), role: role.into(), author: if role == "tool" { "read_file".into() } else { String::new() },
            body, status: "done".into(), ..ChatMessage::default()
        }).collect();
        (state, session)
    }

    fn serve(reader: &mut BodyReader, state: &AppState, request: ReadRequest, seq: &mut u64) {
        *seq += 1;
        let id = format!("body-read-{seq}");
        let command = CommandEnvelope {
            protocol: PROTOCOL, kind: "command".into(), request_id: id.clone(), op: "history.page".into(),
            target: json!({"session_id": request.session_id.clone()}), payload: request.payload.clone(), expected_seq: None, expected_epoch: None,
        };
        reader.bind(id.clone(), request).unwrap();
        let receipt = fractal_execution::history::handle(state, &command, *seq);
        assert_eq!(receipt.outcome, "accepted", "{}: {}", receipt.code, receipt.message);
        reader.accept(&id, &receipt.result).unwrap();
    }

    fn read_all(reader: &mut BodyReader, state: &AppState, seq: &mut u64) -> String {
        let mut seen = String::new();
        loop {
            assert_eq!(reader.byte_offset(), seen.len(), "range must start exactly after previous UTF-8 bytes");
            assert!(reader.text().len() <= DISPLAY_BYTES);
            seen.push_str(reader.text());
            assert!(reader.storage_bytes() <= WIRE_BYTES + ID_BYTES + OWNED_REQUESTS * REQUEST_ID_BYTES + 4096);
            if !reader.can_next() { break; }
            if let Some(request) = reader.next_range() { serve(reader, state, request, seq); }
        }
        seen
    }

    #[test]
    fn every_unicode_byte_of_a_huge_middle_tool_is_visible_through_real_history_pages() {
        let tool = "α🙂漢\n".repeat(260_000);
        assert!(tool.len() > 2_000_000);
        let (state, session) = fixture(vec![("you", "read this file".into()), ("tool", tool.clone()), ("assistant", "short answer after tool".into())]);
        let mut reader = BodyReader::new();
        let mut seq = 0;
        let request = reader.open(&session, 1).unwrap();
        serve(&mut reader, &state, request, &mut seq);
        assert_eq!(read_all(&mut reader, &state, &mut seq), tool);
        assert!(!reader.conversation_end(), "body end is separate from conversation end");
        let request = reader.next_message().expect("trailing assistant is a separate message");
        assert_eq!(request.payload["start_index"], 2);
        serve(&mut reader, &state, request, &mut seq);
        assert_eq!(reader.text(), "short answer after tool");
        assert!(reader.conversation_end());
        assert!(reader.next_message().is_none());
        let absent = reader.open(&session, 3).unwrap();
        serve(&mut reader, &state, absent, &mut seq);
        assert!(reader.text().is_empty());
        assert!(reader.conversation_end());
        assert!(reader.note().contains("Такого сообщения нет"));
        assert!(reader.previous_message().is_some());
    }

    #[test]
    fn one_megabyte_tool_followed_by_assistant_is_selected_instead_of_the_last_message() {
        let tool = "file body\n".repeat(120_000);
        let (state, session) = fixture(vec![("tool", tool.clone()), ("assistant", "not the selected body".into())]);
        let mut reader = BodyReader::new();
        let mut seq = 0;
        let request = reader.open(&session, 0).unwrap();
        serve(&mut reader, &state, request, &mut seq);
        assert_eq!(read_all(&mut reader, &state, &mut seq), tool);
    }

    fn page(session: &str, offset: usize, total: usize, text: String, sha: &str) -> Value {
        let end = offset + text.len();
        serde_json::to_value(HistoryPage {
            session_id: session.into(),
            fragments: vec![HistoryFragment {
                index: 0, message_id: "chosen-message".into(), role: "tool".into(), author: "fixture".into(),
                status: "done".into(), meta: String::new(), updated_at: 1,
                body_sha256: sha.into(), body_offset: offset, body_total_bytes: total,
                body: text, message_complete: end == total,
            }],
            next: (end < total).then(|| Cursor { index: 0, offset: end, message_id: "chosen-message".into(), body_sha256: sha.into() }),
            complete: end == total,
        }).unwrap()
    }

    #[test]
    fn late_generation_wrong_session_and_changed_hash_cannot_mix_bodies() {
        let sha = "a".repeat(64);
        let other_sha = "b".repeat(64);
        let mut reader = BodyReader::new();
        let old = reader.open("session-A", 0).unwrap();
        reader.bind("old".into(), old).unwrap();
        let current = reader.open("session-B", 0).unwrap();
        reader.bind("current".into(), current).unwrap();
        assert!(reader.owns_request("old"));
        reader.accept("old", &page("session-A", 0, 4, "old!".into(), &sha)).unwrap();
        assert_eq!(reader.session_id(), Some("session-B"));
        assert!(reader.inflight());
        assert!(reader.text().is_empty());
        assert!(reader.accept("current", &page("wrong-session", 0, 4, "bad!".into(), &sha)).is_err());
        assert!(!reader.inflight());
        let retry = reader.retry().unwrap();
        reader.bind("retry".into(), retry).unwrap();
        reader.accept("retry", &page("session-B", 0, 8, "good".into(), &sha)).unwrap();
        let next = reader.next_range().unwrap();
        reader.bind("next".into(), next).unwrap();
        assert!(reader.accept("next", &page("session-B", 4, 8, "new!".into(), &other_sha)).is_err());
        assert!(reader.text().is_empty());
        let restart = reader.retry().unwrap();
        assert_eq!(restart.payload["start_index"], 0);
        reader.bind("restart".into(), restart).unwrap();
        reader.accept("restart", &page("session-B", 0, 4, "new!".into(), &other_sha)).unwrap();
        assert_eq!(reader.text(), "new!");
        reader.close();
        reader.accept("next", &page("session-B", 4, 8, "old!".into(), &sha)).unwrap();
        assert!(!reader.is_open());
        assert!(reader.text().is_empty());
    }

    #[test]
    fn previous_anchors_and_request_ids_are_bounded_and_old_ranges_restart_honestly() {
        let sha = "c".repeat(64);
        let piece = "🙂".repeat(DISPLAY_BYTES / 4);
        let pages = PREVIOUS_ANCHORS + 5;
        let total = pages * DISPLAY_BYTES;
        let mut reader = BodyReader::new();
        let mut request = reader.open("owned", 0).unwrap();
        for number in 0..pages {
            let offset = request.payload.get("cursor").and_then(|cursor| cursor.get("offset")).and_then(Value::as_u64).unwrap_or(0) as usize;
            reader.bind(format!("page-{number}"), request).unwrap();
            reader.accept(&format!("page-{number}"), &page("owned", offset, total, piece.clone(), &sha)).unwrap();
            assert!(reader.anchor_count() <= PREVIOUS_ANCHORS);
            assert!(reader.storage_bytes() < DISPLAY_BYTES + 8192);
            if number + 1 == pages { break; }
            request = reader.next_range().unwrap();
        }
        assert_eq!(reader.anchor_count(), PREVIOUS_ANCHORS);
        for number in 0..PREVIOUS_ANCHORS {
            let previous = reader.previous_range().unwrap();
            let offset = previous.payload["cursor"]["offset"].as_u64().unwrap() as usize;
            let id = format!("previous-{number}");
            reader.bind(id.clone(), previous).unwrap();
            reader.accept(&id, &page("owned", offset, total, piece.clone(), &sha)).unwrap();
        }
        assert_eq!(reader.anchor_count(), 0);
        assert!(reader.byte_offset() > 0);
        let restart = reader.previous_range().expect("older than bounded anchors can reread start");
        assert_eq!(restart.payload["start_index"], 0);
        reader.bind("start-again".into(), restart).unwrap();
        reader.accept("start-again", &page("owned", 0, total, piece, &sha)).unwrap();
        assert_eq!(reader.byte_offset(), 0);
        assert!(reader.note().contains("Открыто начало"));
    }

    #[test]
    fn failed_enqueue_stale_cursor_and_local_backward_ranges_are_recoverable() {
        let (state, session) = fixture(vec![("tool", "α🙂漢".repeat(10_000))]);
        let mut reader = BodyReader::new();
        let first = reader.open(&session, 0).unwrap();
        reader.queue_failed(&first, "read queue full");
        assert!(!reader.inflight());
        let mut seq = 0;
        let retry = reader.retry().unwrap();
        serve(&mut reader, &state, retry, &mut seq);
        let first_text = reader.text().to_string();
        assert!(reader.next_range().is_none(), "next display slice already in this wire page");
        let second_offset = reader.byte_offset();
        let second = reader.text().to_string();
        assert!(second_offset > 0);
        assert!(reader.previous_range().is_none());
        assert_eq!(reader.byte_offset(), 0);
        assert_eq!(reader.text(), first_text);
        assert!(reader.next_range().is_none());
        assert_eq!(reader.byte_offset(), second_offset);
        assert_eq!(reader.text(), second);
        let pending = reader.retry().unwrap();
        reader.bind("stale".into(), pending).unwrap();
        reader.fail("stale", "stale_cursor", "source changed");
        assert!(reader.text().is_empty());
        assert!(!reader.inflight());
        assert!(reader.retry().unwrap().payload.get("start_index").is_some());
    }

    #[test]
    fn oversized_and_discontinuous_pages_are_rejected_before_retention() {
        let sha = "d".repeat(64);
        let mut reader = BodyReader::new();
        let request = reader.open("owned", 0).unwrap();
        reader.bind("large".into(), request).unwrap();
        let too_large = page("owned", 0, WIRE_BYTES + 1, "x".repeat(WIRE_BYTES + 1), &sha);
        assert!(reader.accept("large", &too_large).is_err());
        assert!(reader.storage_bytes() < 4096);
        let request = reader.retry().unwrap();
        reader.bind("gap".into(), request).unwrap();
        assert!(reader.accept("gap", &page("owned", 1, 4, "abc".into(), &sha)).is_err());
        assert!(reader.text().is_empty());
    }
}
