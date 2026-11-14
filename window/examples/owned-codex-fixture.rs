//! Deterministic owned QA peer for the production Codex adapter.
//!
//! This is an example binary, never the product or a model. Point only an owned
//! QA host's FRACTAL_CODEX_EXE at this binary. It ignores the adapter's argv and
//! implements the JSON-lines subset consumed by execution/src/backend.rs.
//! No auth, provider profile, tools, command execution or filesystem effects.
//! Exact QA_HOLD, QA_PERMISSION, QA_ERROR and QA_LONG select bounded QA scenes.

use serde_json::{Value, json};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

const MAX_LINE: u64 = 2 * 1024 * 1024;
const LIFETIME: Duration = Duration::from_secs(300);
const HOLD_TIME: Duration = Duration::from_secs(45);
const PERMISSION_TIME: Duration = Duration::from_secs(90);
const MODELS: [&str; 2] = ["owned-fixture-balanced", "owned-fixture-detailed"];

struct ActiveTurn {
    id: String,
    item_id: String,
    permission_id: Option<Value>,
    due: Instant,
    held: bool,
}

struct Peer {
    thread: String,
    model: String,
    serial: u64,
    active: Option<ActiveTurn>,
}

fn emit(out: &mut impl Write, value: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &value)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn reply(out: &mut impl Write, id: &Value, result: Value) -> io::Result<()> {
    emit(out, json!({"id":id,"result":result}))
}

fn notify(out: &mut impl Write, method: &str, params: Value) -> io::Result<()> {
    emit(out, json!({"method":method,"params":params}))
}

fn models() -> Value {
    let data = MODELS.iter().enumerate().map(|(n, id)| json!({
        "id":id,
        "displayName":if n == 0 { "QA · обычный ответ" } else { "QA · подробный ответ" },
        "description":"Синтетический локальный исполнитель для проверки окна; не модель.",
        "defaultReasoningEffort":"medium",
        "supportedReasoningEfforts":[
            {"reasoningEffort":"low","description":"QA · коротко"},
            {"reasoningEffort":"medium","description":"QA · обычно"},
            {"reasoningEffort":"high","description":"QA · подробно"}
        ]
    })).collect::<Vec<_>>();
    json!({"data":data,"nextCursor":null})
}

fn normal_text(long: bool) -> String {
    let mut text = String::from(
        "Синтетический ответ для проверки Fractal.\n\n\
         Начните с одного понятного результата: сформулируйте вопрос, при необходимости выберите файл и отправьте сообщение. \
         Настройки CLI и разговора относятся к выбранной вкладке. Черновик остаётся в своём разговоре.\n\n\
         Для удобного рабочего дня достаточно трёх шагов:\n\
         1. Выберите разговор или начните новый.\n\
         2. Напишите, что хотите получить, и добавьте нужный файл.\n\
         3. Прочитайте ответ и продолжите с того же места.\n\n\
         Это локальный QA-сценарий. Модель, команды и файловые инструменты не запускались."
    );
    if long {
        for n in 1..=64 {
            text.push_str(&format!(
                "\n\nРаздел {n}. Проверка длинного ответа\n\
                 Текст остаётся в разговоре и читается прокруткой. Ввод следующего сообщения доступен внизу окна; \
                 переход к другому разговору сохраняет его черновик. Этот абзац создан детерминированным QA-исполнителем \
                 и позволяет проверить перенос строк, фокус, чтение истории и возврат к последнему сообщению."
            ));
        }
    }
    text
}

impl Peer {
    fn complete(&mut self, out: &mut impl Write, text: &str, status: &str) -> io::Result<()> {
        let Some(turn) = self.active.take() else { return Ok(()); };
        if !text.is_empty() {
            notify(out, "item/agentMessage/delta", json!({
                "threadId":self.thread,"turnId":turn.id,"itemId":turn.item_id,"delta":text
            }))?;
            notify(out, "item/completed", json!({
                "threadId":self.thread,"turnId":turn.id,
                "item":{"id":turn.item_id,"type":"agentMessage","text":text}
            }))?;
        }
        notify(out, "turn/completed", json!({
            "threadId":self.thread,"turnId":turn.id,
            "turn":{"id":turn.id,"status":status,"error":null}
        }))
    }

    fn handle(&mut self, out: &mut impl Write, message: Value) -> io::Result<()> {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            let pending = self.active.as_ref().and_then(|turn| turn.permission_id.as_ref());
            if pending == Some(&id) {
                let decision = message.pointer("/result/decision").and_then(Value::as_str).unwrap_or("unknown");
                match decision {
                    "accept" => self.complete(out,
                        "Синтетический QA-запрос разрешён один раз. Никакая команда не выполнялась.", "completed")?,
                    "decline" => self.complete(out,
                        "Синтетический QA-запрос отклонён. Никакая команда не выполнялась; можно продолжить разговор.", "completed")?,
                    "cancel" => self.complete(out,
                        "Синтетический QA-ход отменён. Никакая команда не выполнялась.", "cancelled")?,
                    _ => self.complete(out,
                        "Синтетический QA-запрос получил неизвестное решение; эффектов нет.", "failed")?,
                }
            }
            return Ok(());
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match method {
            "initialize" => reply(out, &id, json!({
                "userAgent":"Fractal owned deterministic QA fixture; no model",
                "platformFamily":"windows","platformOs":"windows"
            }))?,
            "initialized" => {},
            "model/list" => reply(out, &id, models())?,
            "thread/start" | "thread/resume" => {
                if self.active.is_some() {
                    emit(out, json!({"id":id,"error":{"code":-32000,"message":"owned fixture turn is active"}}))?;
                    return Ok(());
                }
                if let Some(thread) = params.get("threadId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
                    self.thread = thread.to_owned();
                }
                if let Some(model) = params.get("model").and_then(Value::as_str).filter(|id| MODELS.contains(id)) {
                    self.model = model.to_owned();
                }
                reply(out, &id, json!({
                    "thread":{"id":self.thread},"cwd":params.get("cwd"),
                    "model":self.model,"reasoningEffort":"medium",
                    "sandbox":{"type":"workspaceWrite","writableRoots":[],
                        "excludeTmpdirEnvVar":true,"excludeSlashTmp":true}
                }))?;
            }
            "turn/start" => {
                if self.active.is_some() {
                    emit(out, json!({"id":id,"error":{"code":-32000,"message":"owned fixture turn is active"}}))?;
                    return Ok(());
                }
                self.serial += 1;
                let turn_id = format!("owned-fixture-turn-{}-{}", std::process::id(), self.serial);
                let item_id = format!("owned-fixture-message-{}-{}", std::process::id(), self.serial);
                let text = params.get("input").and_then(Value::as_array)
                    .map(|parts| parts.iter().filter_map(|part| part.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                let permission = text.contains("QA_PERMISSION");
                let held = !permission && text.contains("QA_HOLD");
                let long = text.contains("QA_LONG");
                let permission_id = permission.then(|| json!(900_000 + self.serial));
                self.active = Some(ActiveTurn {
                    id:turn_id.clone(),item_id:item_id.clone(),permission_id:permission_id.clone(),
                    due:Instant::now() + if permission { PERMISSION_TIME } else { HOLD_TIME },held,
                });
                reply(out, &id, json!({"turn":{"id":turn_id}}))?;
                notify(out, "item/started", json!({"threadId":self.thread,"turnId":turn_id,
                    "item":{"id":item_id,"type":"agentMessage"}}))?;
                if let Some(permission_id) = permission_id {
                    emit(out, json!({"id":permission_id,"method":"item/commandExecution/requestApproval","params":{
                        "threadId":self.thread,"turnId":turn_id,"kind":"command",
                        "command":"QA preview only; no execution","reason":"Синтетическая проверка выбора разрешения. Команда не выполняется.",
                        "availableDecisions":["accept","decline","cancel"]
                    }}))?;
                } else if text.contains("QA_ERROR") {
                    notify(out, "error", json!({"threadId":self.thread,"turnId":turn_id,
                        "willRetry":false,"error":{"message":"Owned QA authorization failure",
                            "codexErrorInfo":{"responseStreamDisconnected":{"httpStatusCode":401}}}
                    }))?;
                    self.complete(out, "", "failed")?;
                } else if held {
                    notify(out, "item/agentMessage/delta", json!({
                        "threadId":self.thread,"turnId":turn_id,"itemId":item_id,
                        "delta":"Синтетическая QA-работа продолжается. Можно переключить разговор или нажать Stop. Автозавершение через 45 секунд."
                    }))?;
                } else {
                    self.complete(out, &normal_text(long), "completed")?;
                }
            }
            "turn/interrupt" => {
                let exact = self.active.as_ref().is_some_and(|turn|
                    params.get("turnId").and_then(Value::as_str) == Some(turn.id.as_str())
                    && params.get("threadId").and_then(Value::as_str) == Some(self.thread.as_str()));
                reply(out, &id, json!({}))?;
                if exact {
                    self.complete(out, "Синтетическая QA-работа остановлена. Файлы и команды не выполнялись.", "cancelled")?;
                }
            }
            _ if !id.is_null() => emit(out, json!({"id":id,"error":{
                "code":-32601,"message":"method outside owned deterministic QA fixture"
            }}))?,
            _ => {},
        }
        Ok(())
    }

    fn tick(&mut self, out: &mut impl Write) -> io::Result<()> {
        if let Some(turn) = &self.active {
            if Instant::now() >= turn.due {
                if turn.held {
                    self.complete(out, "Синтетическая QA-работа завершена по таймеру. Никакие команды не выполнялись.", "completed")?;
                } else {
                    self.complete(out, "Синтетический QA-запрос не получил решения за 90 секунд. Эффектов нет.", "failed")?;
                }
            }
        }
        Ok(())
    }
}

fn main() -> io::Result<()> {
    // Optional owned-proof audit contains protocol method names only, no input
    // bodies. Each peer owns its own file; normal examples are unaffected.
    struct Audit(Option<std::fs::File>);
    impl Audit {
        fn event(&mut self, event: Value) {
            if let Some(file) = &mut self.0 { let _ = writeln!(file, "{event}"); let _ = file.flush(); }
        }
    }
    impl Drop for Audit { fn drop(&mut self) { self.event(json!({"event":"peer_exit","pid":std::process::id()})); } }
    let mut audit = Audit(std::env::var_os("FRACTAL_OWNED_PEER_AUDIT").map(|directory| {
        std::fs::OpenOptions::new().write(true).create_new(true)
            .open(std::path::PathBuf::from(directory).join(format!("peer-{}.jsonl",std::process::id()))).expect("owned audit file")
    }));
    audit.event(json!({"event":"peer_started","pid":std::process::id()}));
    let (send, receive) = mpsc::sync_channel::<io::Result<Value>>(16);
    std::thread::spawn(move || {
        let mut reader = BufReader::new(io::stdin());
        loop {
            let mut bytes = Vec::new();
            let read = (&mut reader).take(MAX_LINE + 1).read_until(b'\n', &mut bytes);
            match read {
                Ok(0) => break,
                Ok(_) if bytes.len() as u64 > MAX_LINE || bytes.last() != Some(&b'\n') => {
                    let _ = send.send(Err(io::Error::new(io::ErrorKind::InvalidData, "owned QA peer input exceeded finite record bound")));
                    break;
                }
                Ok(_) => {
                    let value = serde_json::from_slice(&bytes).map_err(io::Error::other);
                    if send.send(value).is_err() { break; }
                }
                Err(error) => { let _ = send.send(Err(error)); break; }
            }
        }
    });
    let started = Instant::now();
    let mut out = io::BufWriter::new(io::stdout().lock());
    let mut peer = Peer {
        thread:format!("owned-fixture-thread-{}", std::process::id()),
        model:MODELS[0].into(),serial:0,active:None,
    };
    while started.elapsed() < LIFETIME {
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(value)) => {
                audit.event(json!({"event":"native_method","method":value.get("method")}));
                peer.handle(&mut out, value)?;
            }
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {},
        }
        peer.tick(&mut out)?;
    }
    peer.complete(&mut out, "Синтетический QA-исполнитель достиг предела времени. Новая работа не запускалась.", "failed")?;
    Ok(())
}
