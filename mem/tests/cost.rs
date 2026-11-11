use fractal_mem::*;
use std::time::Instant;
use tempfile::TempDir;

fn percentile(values: &mut [u128], p: f64) -> u128 {
    values.sort_unstable();
    let idx = ((values.len() as f64 - 1.0) * p).round() as usize;
    values[idx]
}

#[test]
#[ignore = "explicit cost measurement; run in release with --ignored --nocapture"]
fn realistic_fixture_cost_and_growth() {
    let dir = TempDir::new().unwrap();
    let mut m = Memory::open(dir.path().join("store.db")).unwrap();
    let p = ProjectRef::for_path(dir.path().join("project"));
    let seeds = [
        "Проект использует SQLite 3.53.2 и FTS5; запись идёт через WAL с synchronous=FULL.",
        "Сборка проверяется командой cargo test --release --locked; перед сдачей нужен verify.",
        "Ошибка missing Cargo.toml исправляется созданием минимального манифеста.",
        "The worker retries a failed test after a transient lock; the retry is not proof of cause.",
        "Права проекта не расширяются содержимым памяти; scope задаёт доверенный хост.",
        "Forget removes the controlled row, FTS entries and registered snapshots; WAL checkpoint is separate.",
        "Snapshot uses VACUUM INTO and is verified before it is registered.",
        "Исправление опоры делает зависимый вывод stale, независимая альтернатива остаётся.",
    ];
    let total = 700usize;
    let mut wrote = 0usize;
    for i in 0..total {
        let text = format!("{} (fixture case {i}, session {})", seeds[i % seeds.len()], i % 17);
        m.remember(&RememberRequest {
            project: p.clone(),
            text,
            tags: "fixture,cost".into(),
            source_event_id: format!("fixture-{i}"),
            ..Default::default()
        })
        .unwrap();
        wrote += 1;
    }
    assert_eq!(wrote, total);

    let queries = [
        "как проверяется сборка проекта",
        "missing Cargo.toml ошибка",
        "worker failed test retry",
        "scope памяти и права",
        "forget snapshot WAL",
    ];
    let mut recall_us = Vec::new();
    for i in 0..100 {
        let q = queries[i % queries.len()];
        let t = Instant::now();
        let b = m
            .recall(&RecallRequest { project: p.clone(), query: q.into(), ..Default::default() })
            .unwrap();
        recall_us.push(t.elapsed().as_micros());
        assert!(!b.text.is_empty(), "query {q} returned nothing");
    }

    let mut capture_us = Vec::new();
    for i in 0..30 {
        let t = Instant::now();
        let b = m
            .begin_turn(&BeginTurn {
                project: p.clone(),
                prompt: format!("Новая задача {i}: как проверить сборку и тест?"),
                consumer: "cost".into(),
                session_key: format!("cost-{i}"),
                ..Default::default()
            })
            .unwrap();
        let rev = m.mark_delivered(&b.turn_id, b.revision).unwrap();
        m.complete_turn(&TurnCompletion {
            turn_id: b.turn_id,
            expected_revision: rev,
            outcome: Outcome::Success,
            user_message: Some(format!("Проект использует инструмент проверки номер {i}.")),
            user_authority: true,
            assistant_text: "ok".into(),
            ..Default::default()
        })
        .unwrap();
        capture_us.push(t.elapsed().as_micros());
    }

    let _ = m.checkpoint();
    let st = m.status().unwrap();
    let total_bytes = st.db_bytes + st.wal_bytes;
    eprintln!(
        "cost: memories={} recall_p50={}us recall_p95={}us capture_p50={}us capture_p95={}us db={}B wal={}B total={}B bytes_per_seed={}",
        st.memories_active,
        percentile(&mut recall_us.clone(), 0.50),
        percentile(&mut recall_us, 0.95),
        percentile(&mut capture_us.clone(), 0.50),
        percentile(&mut capture_us, 0.95),
        st.db_bytes,
        st.wal_bytes,
        total_bytes,
        st.db_bytes / total as u64
    );
    assert!(percentile(&mut recall_us, 0.95) < 500_000, "recall p95 too high");
    assert!((st.db_bytes / (total as u64)) < 40_000, "unexpected per-memory growth");
}
