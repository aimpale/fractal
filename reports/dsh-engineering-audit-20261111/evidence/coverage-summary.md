# Сводка охвата архива (family-level)

Это **не** per-file утверждение «каждый файл прочитан». Полный per-file статус неизвестен: fork-отчёты фиксировали охват зонами/классами, а не построчным списком. Ниже — честная сводка: каждая из 8 287 физических единиц отнесена к 30 материальным семействам (`archive-coverage.jsonl`), для семейства указан способ/граница; отдельно перечислено непокрытое.

## 1. Учёт

- 8 287 файлов / 617 569 882 байта — все в `archive-coverage.jsonl`; сумма `files`/`bytes` равна инвентарю.
- 30 семейств: 22 `partial`, 5 `machine`, 1 `unread`, 2 `metadata`.
- `partial` здесь означает: **семейство триажировано, ключевые/решающие представители прочитаны, но не все файлы семейства**. Это сознательно слабее, чем «все файлы прочитаны».
- `machine` — логи/JSONL/медиа/манифесты разобраны машинно/классифицированы; визуальное/построчное чтение не заявляется.
- `unread` — не читано.
- `metadata` — индексы/манифесты/README прочитаны.

| Статус семейства | Семейств | Файлов | Байт |
|---|---:|---:|---:|
| `partial` | 22 | 6 856 | 241 499 453 |
| `machine` | 5 | 1 278 | 330 047 782 |
| `unread` | 1 | 127 | 8 951 610 |
| `metadata` | 2 | 26 | 37 071 037 |
| **Всего** | **30** | **8 287** | **617 569 882** |

## 2. Что реально прочитано содержательно (оценка, не точный счёт)

Fork-отчёты дают не «число файлов», а объём/выборку:

| Fork | Зона | Содержательно | Машинно | Остаток |
|---|---|---|---|---|
| f01 | CURRENT/src | ключевые цепи кода (~30–40 файлов/модулей) | инвентарь, mod↔файлы, surface↔enum, тесты, callers | тела fc-graph/index/lang, fc-hire/place/dsh/host, fc-providers/client, fc-journal/gate/land/janitor/verify, ~2 800 строк view/state, fm-learn/rules/select, Python capture/lifecycle/teacher |
| f02 | CURRENT docs | ~40 документов / 0,8 МБ | 749+233+150 файлов, aliases | тела audit fix (~3,5 МБ), review dsh-logic (~4 МБ), logs .err (~5 МБ), origins, eng-pack, bundles |
| f03 | PC context | 26 файлов / ~175 КБ | 4 JSONL (2 998 записей), aliases, 2 098 inventory, byte compare | 18,7 МБ fractal-map/logs (409), 17,8 МБ review (201), fractalcode/dev/архив 1 085, FMS tests/checks |
| f04/f14 | BASE-373 | 26 + 14 файлов / ~1,1 МБ | 77 wave-файлов, 47, crosswalk | ~26 файлов f14 + 215 f04: plan-input, remaining-v2-reviewer, Z06, narrow-IDverify, author-дельты |
| f05 | WORKSPACE docs | ~55 документов / 2,2 МБ | версии/списки/aliases | backup chat events (132 МБ), медиа, тела .py/.rs, 700 КБ checks, 330 КБ договоров, реестр 750 КБ |
| f06 | WORKSPACE code | ~40 файлов / 0,9 МБ | версии/aliases/grep | 542 .rgba, тела janitor/install/gate/land/providers/verify, 19 логов box |
| f07 | PERSISTENT/чаты | 35 текстов / 1,1 МБ | 549 медиа, 375+108 деревьев, TOPIC/EXCLUSIONS | 549 изображений (кроме f13), .git/.exe/шрифты, 2 входа плана, стенограмм нет |
| f13/f17 | медиа | 34 изображения + 12 docx + 8 ttf = 52; f17: 9/9 mp4 + 11 кадров | 1 286 объектов (SHA/dHash/классы); 9 mp4/45 кадров | 664 изображения, 541 .rgba, 1 .res (Win32-иконки, разобран), 3 exe .bak, 73 chat-attachment |
| f15 | memory chain | 31 файл / ~9,5 тыс. строк | Rust/Python сверка | contracts/**, 71/72 теста, bench/*, accept/{run,tape} |

**Оценка по файлам (не точный счёт):** содержательно прочитано порядка **200–300** уникальных файлов; машинно классифицировано/разобрано порядка **1 500–2 000** (медиа/логи/JSONL/манифесты); остальные ~6 000+ файлов не читаны построчно. Это и есть причина, по которой полный проход не закрыт.

## 3. Точный непокрытый остаток (по отчётам)

**CURRENT**
- `CURRENT/fractal-recovery/archive` 20, `backup` 19, `logs` 62, `origins` 12, `scripts` 8, `skills-install` 2, `_stage` 4 — не читаны.
- Тела `fc-journal`, `fc-gate`, `fc-land`, `fc-janitor`, `fc-verify`, `fc-providers/client`, `fc-graph/index/lang`, `fc-hire/place/dsh/host`; ~2 800 строк `fc-view/state`; тела `fm-learn/rules/select`.
- `audit/*.fix*` (~3,5 МБ), `review/*dsh-logic*` (~4 МБ), `logs/*.err` (~5 МБ), `origins`, eng-pack, method-v2 bundles.

**PC-ACCESSIBLE**
- 18,7 МБ `fractal-map/logs` (409 транскриптов), 17,8 МБ `fractal-map/review` (201 файл), `fractalcode/dev/архив` 1 085 файлов, FMS tests (72), contracts/checks, bench/tools.

**BASE-373**
- f04: 215 файлов / ~11 МБ (`plan-input` 65/4 МБ, `remaining-v2-reviewer` 67/2 МБ, MASTER-SUMMARY/дельты, JOURNAL/PLAN, хвосты P04–P10).
- f14: 26 файлов: `Z13-delta-R1R7`, 4 narrow-IDverify, 6 author-дельт, 4 clean-inputs, 7 Z06/Z06.fix2, METHOD-v2-ROLLOUT, BRIEF-template-v2, METHOD-v2-block-fix-accept. Z06 — главный остаток (полный цикл audit→IDverify→fix2→lead-check).

**WORKSPACE-HISTORICAL**
- `backup-20261106` chat events/attachments (132 МБ) — только классификация; 549 изображений не открыты; `.git`/`.exe`/шрифты исключены, `.res` разобран f17 (Win32-иконки).
- Тела 319 `.py` + 208 `.rs`; 700 КБ checks; 330 КБ договоров gb; `fc-view-work/docs/реестр.json` 750 КБ; 19 логов box; 542 `.rgba`; 306 кадров маскота.
- Отсутствуют два входа, названные планом окна (`research/fractal-chat-fixtures-2026-11-06.md`, `chat-events-sources-2026-11-06.md`); их содержание выжило только как 2 вложения .md.

**PERSISTENT-HISTORICAL**
- Стенограмм/`message_id`/`store.db` нет; 549 медиа только классифицированы; `.git`/`.exe`/шрифты исключены; 73 chat-attachment из 141 не найдены (дедуп или пропуск не установлен).

**Медиа**
- 664 изображения не открывались; 541 `.rgba` — кадры анимации (не решения); 9/9 `.mp4` декодированы f17: два — записи Linux-прототипа (1600×1000, Xvfb), один — утверждённая петля маскота, остальное AI-клипы; 1 `.res` — Win32-иконки (разобран, не Slint); 3 `.exe.bak` — политика; отсутствуют 3 fault-сцены (`3-diff-ring`, `14-fault`, `32-obs-faults`), Windows-прогон не выполнялся (PE собран, но не запущен).

## 4. Вердикт

- **Идентичность/структура — закрыты:** 8 287/8 287 хешированы, манифесты сверены, aliases учтены, вложенный ZIP проверен.
- **Содержательный проход — частичный:** ~200–300 файлов содержательно, ~1 500–2 000 машинно, ~6 000+ не читаны построчно; точные категории выше.
- **Полный архивный проход не закрыт.** Формулировка «полный архив проверен» не ставится. Для закрытия нужен адресный добор перечисленных категорий, прежде всего: BASE `plan-input`/`remaining-v2-reviewer`/Z06, CURRENT `fc-journal/gate/land/janitor/verify` и `audit/review` тела, PC `fractal-map/logs|review` и `fractalcode/dev/архив`, WORKSPACE `checks/договоры` и медиа-выборка. Влияние на архитектурный вердикт ограничено (эти материалы в основном исторические/подтверждающие), но формально охват неполон.
