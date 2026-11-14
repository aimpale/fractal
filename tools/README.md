<!-- GENERATED from repo/project.json; edit canonical data, then run python tools/project_truth.py --write. Check: python tools/project_truth.py --check. -->

# Локальные проверки и передача оснований

Это dev-инструменты на Python stdlib. Они не являются общим продуктовым CLI,
не запускают модели, не выдают полномочия и не управляют настоящими stores.
Смысловые правила остаются в [методике](../method/README.md), текущая работа —
[NEXT](../NEXT.md). Единственная редактируемая запись определений, требований, текущих фактов и долгов — project.json; эти документы являются производными представлениями.

## Каноническая запись и публикация

Из repo изменить project.json и выполнить:

```powershell
python -B tools/project_truth.py --write
python -B tools/project_truth.py --check
python -B tools/repo_check.py
```

Generated Markdown/coverage не редактируются отдельно. Manifest хранит хеши
прошлой публикации и accepted semantic fields: смена текущего факта допустима;
изменение критерия/definition/invariant/phase intent требует causal change record
exact before→after hash, reason→change→dependencies/affected IDs/consumers→effect→verification/evidence и authority/source. Goal/mandatory property/rights требуют записанного решения пользователя по действующей методике; editorial/same-intent остаются в уже выданном scope. Это исполняет принятое правило
сохранения свойств, не добавляет согласования каждой routine правки. Удаление
49 baseline ID/13 этапов, неверные refs/циклы, overclaim и ручная правка view
дают отказ. Первый --adopt применим только при начальной конверсии; прежние
точные входы сохраняются до неё. Checker не доказывает смысловую полноту.

## Адресный consumer contract

delegation_contract.py использует проверку handoff.py и отдельно закреплённые
issuer/contract/current canonical SHA. Различает notice/received/started/completed
и independent verdict. Фиксированный CLI consumer читает выбранные критерии и
invariants; receipts подтверждают это ограниченное программное потребление.
Они не аутентифицируют враждебного same-user editor и не доказывают LLM
понимание/подчинение, полезность или пользовательскую приёмку. Callback —
доверенный локальный код, declared paths не являются OS confinement.
Native-launch отказан до эффекта, пока input/effect boundary не проверен.
Started без completed — unknown: сначала сверить, автоматического replay нет.
Изменённый canonical/packet/contract требует новой сверки и нового attempt.

## Проверка бумаги

Из корня repo на этой машине можно использовать существующий явный interpreter:

```powershell
& 'C:\Python315\python.exe' -B tools/repo_check.py
& 'C:\Python315\python.exe' -B -m unittest discover -s tools -p 'test_*.py'
```

Проверяются объявленные действующие документы/модули и явно назначенная активная задача, если она есть.
Исторические отчёты и hash manifests не становятся активными по directory glob.
Нужный manifest назначается явно: `--hash-manifest относительный-путь`;
это проверка синтаксиса SHA-записей, не байтов, истинности или принятия результата.
Python315 здесь — проверенный маршрут запуска, не требование обновить все среды.
Обычное имя `python` пока может выбирать Conda; uninstall отдельно не выполнялся.

## Ограниченный handoff

Например, spec для одного небольшого источника:

```json
{
  "schema": "fractal.dev.handoff.spec.v1",
  "consumer": "root-example",
  "owner": "Root",
  "cleanup_event": "После завершения проверки этой передачи",
  "sources": [
    {
      "path": "method/submission.md",
      "mode": "live",
      "role": "submission-criteria",
      "status": {
        "value": "declared-current",
        "declared_by": "Root",
        "basis": "Назначенный источник нынешнего поручения"
      }
    }
  ]
}
```

Сохранить spec в своей назначенной временной территории. Из repo:

```powershell
& 'C:\Python315\python.exe' -B tools/handoff.py pack --root . --spec SPEC --consumer root-example --out PACKET
& 'C:\Python315\python.exe' -B tools/handoff.py verify --root . --packet PACKET --consumer root-example
```

Consumer использует выданный проверенный snapshot. `--json` возвращает также
структурированные refs/хеши. Live-изменение вызывает отказ; режим `git` требует
точный40-hex commit и сохраняет исторический статус. Явный диапазон строк
допустим, но не превращает фрагмент в весь документ. Защитные пределы конечны,
неподдержанное/превышение не обрезается молча. `--out` создаёт новый файл,
существующий не перезаписывает. Packet временный, его owner/событие закрытия явны.

Статус источника объявлен автором spec, не вычислен из текста. `origin=reference`,
`user_authority=false`; проверенные байты не доказывают понимание, пользу,
получение другим процессом или приёмку. Передача в stdout — verified export;
фактическое потребление фиксирует вызывающая сторона. Самохешируемый JSON и
consumer ID не аутентифицируют чужого пользователя. Это cooperating same-user
механизм, не новый sandbox против враждебной конкурентной замены путей.

## Условия хранения

`tools/handoff.py retention inspect --root ROOT --manifest MANIFEST --json`
читает явные targets и назначенные source refs. Manifest имеет schema
`fractal.dev.retention.v1`; поля/ограничения реализованы в `handoff.py`, актуальный
пример исполнения и результат — в приёмке dev/sol/ACCEPTANCE-paper-delivery-hygiene-20261112.md.

Различаются наблюдённое присутствие, объявленный consumer, актуальность source,
условия завершения и известный отказ. Текст события или возраст не доказывают
его наступления. Review_due не разрешение удалить. Каталог не обходится
рекурсивно, содержимое targets не читается, source refs проверяются отдельно.
Declared size не свежий recursive замер и не освобождённое место.

Инструмент не удаляет, не перемещает, не обновляет cache и не повторяет прежний
policy-отказ. Полный цикл остаётся обязанностью владельца ресурса; автоматическая,
ручная и неподдержанная части называются отдельно. Авторитетные данные памяти,
профили/auth и live пользовательские данные не обычный disposable cache.

## Общая Rust сборка и окончание хранения

Для следующей совместимой серии проверок всех Rust modules использовать один
явный target C:\Users\admin\fractal\dev\build-cache\rust, назначив одного
Cargo writer в canonical current/действующем ledger. Фактические consumer, writer и событие
окончания хранения указываются там; путь в справке сам не разрешает создавать
или сохранять кэш без потребности. Новый worktree не получает полный отдельный
target автоматически. При несовместимости сначала объяснить
необходимость отдельного cache и событие его удаления.

После последнего release/proof сохранить executable вне target с source/SHA
и достаточным свидетельством, проверить отсутствие процессов и consumers,
удалить закрытый cache в выданных правах и проверить результат. Runtime data,
native private cache/auth и чужие файлы этим правилом disposable не становятся.
Фактическая уборка, неизвестный старый отказ и текущие consumers различаются в canonical records; NEXT/OBLIGATIONS — их проекции.

## Scoped acceptance и следующий ход

`--accept-receipt PATH --receipt-sha256 SHA` проверяет выданный exact-scope Root verdict/proof pins, применяет названные acceptance/debt effects и сразу публикует/checks views. Новый norm/right/code или whole-phase closure из receipt не выводятся. `--admit dependent-assignment|delivery` проверяет mandatory outputs, hypothesis verification/conclusion/decision/effect-or-reasoned-retain/consumer acceptance и current source pin. Open stage допускается как честный факт, но не как основание новой зависимой выдачи. `repair|review|verify` допускаются только по отдельно закреплённому issuer purpose, не model payload. Controlled issue API вызывает тот же gate до callback/effect. Это не глобальный запрет обхода через все collaboration/host tools.

## Actual production и named preview

Root-reviewed immutable `fractal.production-footprint.v1` перечисляет точные production consumers/package pins. Known text hashes normalize CRLF→LF; binary hashes stream exact bytes. External test/docs files не являются production footprint. Actual managed changes без нового Root baseline блокируют dependent/delivery в CLI/controlled issuer и дают finding repo_check; repair/review остаются допустимыми. Это проверка named consumers, не global collaboration/OS fence.

`--admit delivery --delivery-id DEL-READY` проверяет точный Root-accepted technical preview, required scoped results/outputs/current defect closure и actual source/package footprint. Оно не ждёт будущей user trial/whole P2 и не закрывает фазу. Issuer binds delivery_id; model payload не выбирает цель. Default dependent/whole-phase допуск остаётся отдельным. Machine verification paths хешируются отдельно и не загружаются в model snapshot/не расширяют старый handoff256KiB cap.
