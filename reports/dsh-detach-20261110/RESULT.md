# DSH-04 — отвязка dsh, Topstickies и дубли: сдача

**База:** main `a5988e398f7f70f0f308a220172a05e2ac8addfe` — `docs: review DSH-03 and assign dsh detachment and approved cleanup`.
**Исполнитель:** dsh, DeepSeek V4.1 Flash, effort=max. Все действия на ПК; передача вручную.
**Ветка сдачи:** `dsh/detach-dsh-20261110`.

---

## 1. Изменённый состав и хеши

Полные diff лежат рядом: `diff/*.diff` (без сокращений, `...` отсутствуют).

| Файл | Было (SHA256) | Стало (SHA256) |
|---|---|---|
| `C:\dsdev\package.json` | `683ACB476BA2E48DBF0A977BDC1A19A05540D3C3C6309D2F2B153FD32FAB7828` | `ED77F774197AC93DF3ECA5363F20FE9E5C5EC76E96F6BB763708DDD4A7599304` |
| `C:\dsdev\cordis.patch.yml` | `56867B1A92BE0AD8AEBCC4989E9F0227DD10C0755DF2B7EF5A5D2C77482852F7` | `EABD1E390AFC6FF2377B8DB0C0B678F6504692FA39DCB8D9C63C82F7A93C17AF` |
| `C:\dsdev\profiles\desktop\package.json` | `FD4BEA3FFB139C1D9F2DFEBBD4FB9CCCB7062C3AF1241CDAE634C83973F85C15` | `185246FC14BCE2D6D16516730DEDB416A52B1E99DEAF13A88D4B7C99D38866B0` |
| `C:\dsdev\profiles\desktop\cordis.patch.yml` | `B6B3DC4A3DDB4C452CC98A592A3163698FB1A037FA4613C720070E90844A011A` | `6BBAC139B5904B308EE919A1F7BBBF491D0BF3019C7CA84B627F3FAA33A3CB58` |
| `C:\dsdev\desktop.py` | `16C3300B24770D20B8DBBEAD8450A171A265B1EE8614111C74589F6FFC3BD7A5` | `AEB81D52D2F4BAE0D426DE02227F5CCAF4843F08C33159E9BBDD67C391AF90EB` |
| `C:\dsdev\launch-desktop.cmd` | `C0DBFD8784047A36D2FE4BFE4EEDC042F290EEEB82332D3932DACB6F4EACC09C` | `D532E44894D93DE9C00DFB5FF816F46110243388A7CBD0C40FFF1FBF15771560B` |
| `C:\dsdev\AGENTS.md` | `2B6F558D77202D361E9810B602FA17EB7E798648BCE16182B2DD21AE388C2945` | `6F89F8A35EF3113062B506A6C26F39EE06D11E8139204A36912CAA4D9BD90A20` |

Восьмого файла нет: `desktop.py` менялся дважды (ступени A и B), итоговый хеш выше.

### Что именно удалено

- **`desktop.py`** (548 → 497 строк): `FC`, `SECRETS`, `CLOSER_TOKEN`, `OLLAMA_KEY`, `CLOSER_PORT`, `DOOR_PORT`, `FRACTAL_HOST`, `door_env()`, `_raise_door()`, строка `native-ollama` в `ROWS`, абзац docstring про дверь Fractal Code.
  Сохранено: `PYTHONW`, `desktop_env`, `window_env`, `_raise_relay`, `take_away`, Job Object, `window_running`, `--watch/--check/--dry/--self-test`.
  `window_env()` теперь возвращает `desktop_env()`: токен closer'а больше не читается.
- **`package.json` (root и профиль)**: убраны link-зависимости `dsh-fractal-hire`, `dsh-fractalmem` и bundle `dsh-fractalmem`.
- **`cordis.patch.yml` (профиль)**: убраны три MCP-вставки — `mcp-fractalmem`, `mcp-fractal-graph`, `mcp-fractal-code`. В профиле они были **включены**.
- **`cordis.patch.yml` (root)**: те же три вставки (там уже `disabled: true`) и провайдер `native-ollama`.
- **`launch-desktop.cmd`**: `C:\miniconda3\pythonw.exe` → `C:\Python315\pythonw.exe`.
- **`AGENTS.md`**: битый указатель заменён короткой рабочей опорой.

Не тронуты: `deepseek-official`/`deepseek-flash`/`effort=max`, `opencode-go` и его relay, `sandbox-policy`, `permission`, `agent-preset-registry`, runtime, credentials, session storage.

---

## 2. Возврат

| | |
|---|---|
| Контрольная точка | `C:\Users\admin\fractal\control-dsh04\originals\` |
| Хеши | `C:\Users\admin\fractal\control-dsh04\SHA256SUMS.txt` |
| Скрипт | `C:\Users\admin\fractal\control-dsh04\restore.ps1` |

Скрипт на чистом Windows PowerShell 5.1, не зависит от dsh, его интерпретатора, пакетов и изменяемых конфигов.

Проверка возврата выполнена **на временной копии** (`%TEMP%\dsh04-restore-test`): восстановлено 7 файлов, повторная сверка `-Verify` дала 7/7 совпадений SHA256. Оригиналы при проверке не изменялись — контрольный прогон подтвердил `unchanged` по всем семи.

Ручной вход: `powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh04\restore.ps1`

---

## 3. Ступени

### Ступень A — отвязка Fractal при прежнем Python

| Состояние | Факт |
|---|---|
| Подготовлено | полный diff, контрольная точка, проверенный возврат |
| Применено к файлам | да, 5 файлов |
| Проверено на составе | `--dump-config` тестового клона профиля: fractalmem / fractal-graph / fractal-code / native-ollama — **0 вхождений** |
| Проверено реальным запуском | тестовый клон профиля **поднялся как сервер**: `dsh web: http://127.0.0.1:58704/?token=…` |
| Проверено в живом окне | **нет** — требует перезапуска Electron-окна (закроет текущую мастер-сессию) |

Надзиратель проверен на прежнем интерпретаторе (Conda): `--dry` показывает только `opencode-go` и `deepseek-official`; `--check` — relay up, window running; `--self-test` — `raise: True; take away: True`, exit 0.

### Ступень B — Python315 для надзирателя

| Состояние | Факт |
|---|---|
| Применено | `PYTHONW` → `C:\Python315\pythonw.exe`; launcher → `C:\Python315\pythonw.exe` |
| Синтаксис | `py_compile` под 3.15.0 — OK |
| Проверено | `--dry`, `--check`, `--self-test` под 3.15: self-test `raise: True; take away: True`, exit 0 |
| `supervise()` целиком | **не проверен** — требует закрытия текущего окна |

`--self-test` под 3.15 запускает именно `C:\Python315\pythonw.exe`, то есть проверяет вторую привязку, а не только компиляцию.

### Что осталось от Conda

Активный потребитель один — **текущий процесс супервизора** `PID 15728`, запущенный до правки из `C:\miniconda3\pythonw.exe`. Он завершится вместе с окном; следующий запуск идёт через Python315.

Неактивные упоминания (не потребители): `plugins\dsh-fractalmem|cordis.patch.yml`, `plugins\dsh-fractal-hire\cordis.patch.yml`, `profiles\web\cordis.patch.yml`, `hooks.json.bak-*`, `*.bak-*`, `__pycache__\desktop.cpython-313.pyc`. В пользовательском PATH `miniconda` остаётся.

---

## 4. Проверки

| Проверка | Результат |
|---|---|
| JSON обоих `package.json` | OK |
| YAML обоих `cordis.patch.yml` | OK (предупреждение только про ожидаемый тег `!!js`) |
| `py_compile` изменённого `desktop.py` | OK (3.13 и 3.15) |
| Отсутствие остатков Fractal в `desktop.py` | `CLOSER_TOKEN/OLLAMA_KEY/door_env/_raise_door/CLOSER_PORT/DOOR_PORT/FRACTAL_HOST/fc.exe` — 0 |
| Композиция профиля | 0 вхождений Fractal-элементов, ключевые записи на месте |
| Монтаж профиля | справка приложения без ошибок слоя |
| Полный запуск профиля | сервер поднялся, порт выдан |
| `--dry` / `--check` / `--self-test` | проходят на обоих интерпретаторах |
| Ответ модели / инструмент / fork | **не выполнялись** — профиль `desktop` управляется Electron и недоступен для CLI; тестовый клон поднимался как сервер, но агентский ход в нём не запускался |

Отдельно: проверка «нет запуска Fractal-MCP/двери этим путём» на уровне состава выполнена (0 вхождений в собранном конфиге). На уровне процессов — дверь `fc.exe` не запускалась, `native-ollama` в `--dry` отсутствует.

---

## 5. Очистка §5

### Topstickies

| Шаг | Факт |
|---|---|
| Процесс | не запущен (PID из прежнего отчёта устарел, сверен) |
| Автозапуск | задача планировщика `TopStickies` → `wscript.exe "…\launch.vbs"`; удалена |
| Каталог | `C:\Users\admin\top-stickies` (111.9 КБ, 5 файлов) — удалён |
| Данные | `%APPDATA%\TopStickies` (5.3 КБ: notes, trash, run.log, pid) — сохранены и удалены |
| Возврат | `C:\Users\admin\fractal\control-dsh04\topstickies-return\` (+ в архиве, раздел `topstickies-return/`) |

### Кодовые дубли

| | |
|---|---|
| Пути | `C:\Users\admin\fractal-audit-remaining\fractalcode`, `…\fractalmem` |
| Логов найдено | 419 (в `fractalmem` — 0) |
| Совпало с уже сохранёнными (SHA256) | 23 |
| Отличающихся сохранено | **396** (4 699.7 КБ) |
| Удалено | оба дерева, **19 450 МБ** |
| Свободно на C: | 514.17 ГБ → 533.27 ГБ (**+19.1 ГБ**) |
| Осталось в audit-remaining | 267.6 МБ (run-артефакты, review, evidence) |

HEAD обоих деревьев перед удалением сверен с оригиналами: совпадал.

Уникальная работа в дублях не обнаружена: содержимое, отличавшееся от сохранённого, — только логи; они сохранены.

---

## 6. Архив

| | |
|---|---|
| Путь | `C:\Users\admin\fractal-archive\fractal-preserved-20261109.zip` |
| Размер | **256 707 116 байт (244.81 МБ)** |
| SHA256 | `4cd1271d68e5f61ea07b82a49f66a14a510b4210c24134e1af620e6eca015711` |
| Записей в ZIP | 3 480 |
| Manifest | 3 479 |

Проверка при пересборке: `testzip` OK; все 3 070 записей прежней версии на месте, содержимое прежних записей не изменилось (кроме самих `index/INDEX.md` и `index/EXCLUSIONS.md`); добавлено 409 записей. Бандлы: 107 / 11 / 2 refs, verify OK. БД: `fractal.db`, `docs.db`, `bus.db` — integrity ok. Временная версия собиралась как `.partial`, проверялась и только затем заменила итоговый файл; предыдущая версия удалена после подтверждения — действующий архив один.

---

## 7. Незавершённое и следующий шаг

**Не завершено:**
1. Активация в живом окне. Изменения применены к файлам и проверены на клоне профиля, но работающее окно держит старый конфиг в памяти.
2. `supervise()` под Python 3.15 — полный цикл «поднять окно → дождаться → снять» не проверялся.
3. Агентские проверки (ответ, инструмент, fork) против изменённого профиля.

**Что нужно от пользователя:** один ручной перезапуск штатным входом — `C:\dsdev\launch-desktop.cmd`. Он закроет текущее окно и поднимет новое уже на Python 3.15 с отвязанным конфигом.

**Возврат до перезапуска:** `restore.ps1` (см. §2), затем прежний вход через `C:\miniconda3\pythonw.exe`.

**Рекомендуемый следующий шаг:** после перезапуска — короткая проверка «ответ + одно инструментальное действие + один fork с возвратом», сверка отсутствия `fc.exe`/Fractal-MCP в процессах, затем отдельным решением — Conda (после перезапуска активных потребителей не остаётся) и остальные группы очистки.

**Ограничение достоверности:** профиль модели и наследование effort описаны по метаданным конфигурации, не по серверной аттестации.
