# DSH-03 — сдача: подготовка очистки Fractal

**База:** main `691e5c329471f78c9d913a399db33c58d6534966` — `docs: restore manual workflow and hand cleanup to dsh`.
**Исполнитель:** dsh, DeepSeek V4.1 Flash, effort=max. Работа на ПК, передача вручную.
**Этап подготовительный:** оригиналы не удалены, живая цепочка не изменена, dsh не перезапускался.

---

## 1. Статус DSH-02 и что выполнено теперь

### DSH-02 не выполнялась

Проверено по адресным следам, а не по отсутствию отчёта:

| Признак | Результат |
|---|---|
| Ветка `dsh/archive-20261109` на origin | отсутствует (есть только `codex/context-integrity`, `codex/functional-proposal`, `dsh/parallel-prep-20261109`, `main`) |
| `C:\Users\admin\fractal-archive` | отсутствовал полностью — ни staging, ни `control`, ни архива |
| Файлы `*.partial`, `*.bundle`, `preserved*` | не найдены |
| Файлы, изменённые 09.11 в `C:\fractalcode`, `fractalmem`, `fractal-map`, `fractal-backup`, `fractal-stage-backup`, `fractalrefactor`, `.fractalmem` | **0** |
| `.git`-файлы с mtime 09.11 | только `index` в 5 worktree, 04:27–04:30 — это следы DSH-01, до выдачи DSH-02 |
| Упоминания `fractal-preserved`, `staging-20261109`, `DSH-02`, `archive-20261109` в `C:\dsdev\sessions` | **нет совпадений** |

**Граница:** проверена указанная область. Утверждение «эффектов нет» ограничено ею; полный обход ПК не делался.

### Исходное состояние репозиториев подтверждено

| Репозиторий | HEAD | Коммитов | Stash | Dirty |
|---|---|---:|---:|---|
| `C:\fractalcode` | `a309c7c48700d0bb1cce8b0a46ebafee3f647ffa` | 959 | 2 | 0 |
| `C:\fractalmem` | `204dd478889e1a277790cc023d91a691b3fe4e44` | 192 | 0 | 0 |

Stash-хеши совпадают с ожидаемыми по DSH-02: `9209fc2ff9abfd60f36e149020f406adcd751a2e`, `75437ade5adca5d6dfe5162eca6d8857b5ffaa11`.

### Выполнено теперь

1. Синхронизирован клон `C:\Users\admin\fractal-work\fractal` до базы (`91c5306 → 691e5c3`, fast-forward, без reset/clean).
2. Собран и проверен один частный архив.
3. Составлена поимённая карта очистки.
4. Подготовлен просматриваемый diff конфигов/запуска — **не применён**.
5. Сдача опубликована отдельной веткой.

---

## 2. Архив

| | |
|---|---|
| Путь | `C:\Users\admin\fractal-archive\fractal-preserved-20261109.zip` |
| Размер | **243.85 МБ** (255 691 496 байт) |
| SHA256 | `51FB3E4BBD187228E2570A8C429F248975432D167610AA2373604F4CD9417982` |
| Записей в ZIP | 3 071 |
| Manifest | `index/MANIFEST.sha256`, 3 070 записей |

### Состав

| Раздел | Файлов | Размер | Что это |
|---|---:|---:|---|
| `git/` | 3 | 42.5 МБ | бандлы `fractalcode` (107 refs), `fractalmem` (11 refs), `dsdev` (2 refs) |
| `db/` | 3 | 145.2 МБ | согласованные снимки `fractal.db`, `docs.db`, `bus.db` |
| `materials/` | 3 028 | 132.3 МБ | доки, отчёты, review, run-артефакты, логи (только текст) |
| `wip/` | 8 | ~2 КБ | diff + status незавершённых worktree |
| `configs/` | 20 | <0.1 МБ | конфиги dsh и профилей для возврата |
| `artifacts/` | 5 | 68 МБ | 4 `fractal*.exe` + концепция Desktop |
| `evidence-zips/` | 2 | 96 МБ | ранее собранные evidence-архивы |
| `index/` | 3 | <0.1 МБ | INDEX, EXCLUSIONS, MANIFEST |

Stash сохранены не через `bundle --all` (он не покрывает предыдущие stash), а как явные refs в зеркальной копии: `refs/preserved/stash0`, `refs/preserved/stash1`. Оригинальные refs/reflog не менялись.

### Проверки

| Проверка | Результат |
|---|---|
| `zipfile.testzip()` | OK, битых записей нет |
| Manifest ↔ ZIP | 3 070 из 3 070, лишних нет |
| `git bundle verify` (fractalcode/fractalmem/dsdev) | rc=0 для всех трёх |
| Stash-объекты в бандле | присутствуют оба |
| Применение stash0 на его базовый коммит | rc=0, 16 путей |
| Применение stash1 на его базовый коммит | rc=0, 2 пути |
| Восстановление `refs/preserved/*` из бандла | fetch rc=0, оба ref на месте |
| `PRAGMA integrity_check` | `fractal.db` ok (22 таблицы), `docs.db` ok (7), `bus.db` ok (6) |
| Пробное извлечение критичных носителей | выполнено во временный каталог, удалён |

### Что неизвестно или неполно

- Содержимое исключённых бинарных деревьев не хешировалось: «не включено» ≠ «не нужно».
- `graph.db` (171 МБ) исключён как производный индекс кода; если он окажется единственным носителем связей — это непроверено.
- Старые резервные копии БД (`~190 МБ`) не включены; текущее состояние — в архиве.
- Архив на том же диске: это возврат после ошибки, не защита от отказа диска.

### Восстановление (проверено)

```bash
git clone fractalcode.bundle fc-restore
git -C fc-restore fetch fractalcode.bundle \
  refs/preserved/stash0:refs/preserved/stash0 \
  refs/preserved/stash1:refs/preserved/stash1
git -C fc-restore log --oneline --all | head
```

---

## 3. Карта очистки

### Оставить активным

| Путь | Потребитель / назначение |
|---|---|
| `C:\Users\admin\fractal-work\fractal` | рабочий repo и GitHub-опора |
| `C:\dsdev` | действующий dsh: runtime, sessions, credentials, профиль |
| `C:\dsdev\profiles\desktop` | живой профиль (`DSH_PROFILE=desktop`) |
| `C:\miniconda3` | **есть посторонний потребитель:** PID 4596 `python.exe C:\Users\admin\top-stickies\topstickies.py`; текущий launcher dsh тоже отсюда |
| `C:\Python315` | кандидат на две Python-привязки: 3.15.0, `pythonw.exe` есть, `desktop.py` компилируется |
| `C:\Users\admin\AppData\Local\FractalCode` | отдельное приложение; `fc.exe` поднимает «дверь» native-ollama и MCP |
| `C:\fractalprofit` | принадлежность не установлена — вне области |

### Сохранить и убрать после проверки

| Путь | Размер | В архиве | Условие перед удалением |
|---|---:|---|---|
| `C:\fractalcode` | 9.7 ГБ | `git/fractalcode.bundle` + WIP-логи | сначала `git worktree remove` для 12 worktree, сверить отсутствие потребителей |
| `C:\fractalmem` | 9.7 ГБ | `git/fractalmem.bundle` | то же, 8 worktree (один prunable) |
| `C:\fcw`, `C:\fcw-i`, `C:\fcw-p`, `C:\fmw`, `C:\fc-w` | 39.3 ГБ | история в бандлах, `wip/` | только после снятия worktree из родительских репозиториев |
| `C:\Users\admin\fractal-audit-remaining` | 19.7 ГБ | `materials/audit-remaining` + evidence-zips | 19.4 ГБ из них — побайтовые копии `fractalcode`/`fractalmem` (тот же HEAD и число коммитов) |
| `C:\fractal-map` | 53 МБ | `materials/fractal-map` | — |
| `C:\fractal-backup` | 49 МБ | `materials/fractal-backup` | — |
| `C:\Users\admin\fractal-stage-backup` | 0.4 МБ | `materials/fractal-stage-backup` | — |
| `C:\Users\admin\fractalrefactor` | 99 МБ | `materials/fractalrefactor` | — |
| `C:\Users\admin\.fractalmem` | 318 МБ | `db/*` + `materials/fractalmem-dot` | БД в архиве; `backups/` **не** в архиве — не удалять без отдельного решения |
| `C:\fc-grok-bot\fractalcode.git` | 24 МБ | нет (bare-зеркало) | только после сверки с бандлом |
| `C:\Users\admin\Desktop\fractal*.exe` | 68 МБ | `artifacts/` | — |
| `C:\Users\admin\fractal-work\_start-package` | — | нет | уточнить принадлежность |

Итого по группе: **≈69 ГБ**, из них 19.4 ГБ — чистый дубль.

### Пока не трогать

| Путь | Причина |
|---|---|
| `C:\fractalprofit` | связь с Fractal не установлена |
| `C:\fc-grok-bot` (кроме `fractalcode.git`) | Grok bot, не наш проект |
| `C:\miniconda3`, envs | другие потребители, включая `topstickies.py`; отдельная группа, uninstall не предлагается |
| `C:\Users\admin\AppData\Local\FractalCode\runtime`, `app\fc.exe*` | активное приложение и его сборки |
| `.fractalmem\backups\*.db*` | не в архиве; удаление потеряет состояние |
| `C:\Users\admin\fractal-work` (сам клон) | действующая опора |

### Зависимости, которые надо снять до удаления

1. `desktop.py` использует `fc.exe` для двери → после diff-плана зависимость исчезает.
2. `profiles\desktop\cordis.patch.yml` объявляет `mcp-fractalmem`, `mcp-fractal-graph`, `mcp-fractal-code` **без** `disabled` — сейчас это самые вероятные активные потребители.
3. Worktree (12 + 8) держат родительские репозитории; удаление каталога раньше `worktree remove` ломает git.

---

## 4. Diff конфигов и запуска (предложение, не применено)

### 4.1 `C:\dsdev\profiles\desktop\cordis.patch.yml`

Убрать три MCP-блока — в профиле они **включены**, в отличие от root:

```diff
@@
-- insert:
-    - id: mcp-fractalmem
-      name: '@deepseek-ai/dsh-mcp-client'
-      config:
-        serverName: fractalmem
-        transport: stdio
-        command: C:/miniconda3/python.exe
-        args: [-u, C:/fractalmem/fractalmem.py, mcp]
-        env: { PYTHONUTF8: "1", PYTHONUNBUFFERED: "1" }
@@
-- insert:
-    - id: mcp-fractal-graph
-      name: '@deepseek-ai/dsh-mcp-client'
-      config:
-        serverName: fractal-graph
-        command: C:/Users/admin/AppData/Local/FractalCode/app/fc.exe
-        args: [graph, serve, --mcp]
-    - id: mcp-fractal-code
-      name: '@deepseek-ai/dsh-mcp-client'
-      config:
-        serverName: fractal-code
-        command: C:/Users/admin/AppData/Local/FractalCode/app/fc.exe
-        args: [mcp]
```

### 4.2 `C:\dsdev\cordis.patch.yml`

Те же три блока (здесь уже `disabled: true` — мёртвые определения) и провайдер `native-ollama` (строки 21–47) — он обслуживал дверь `fc.exe`:

```diff
@@
-      native-ollama:
-        apiKeyEnv: NATIVE_GATEWAY_TOKEN
-        baseURL: http://127.0.0.1:11535/v1
-        ... (весь блок до models)
```

`deepseek-official` / `deepseek-flash` / `reasoningEffort: max` — **не трогать**.

### 4.3 `C:\dsdev\package.json`

```diff
-    "dsh-fractal-hire": "link:C:/dsdev/plugins/dsh-fractal-hire",
-    "dsh-fractalmem": "link:C:/dsdev/plugins/dsh-fractalmem"
@@
       "bundles": [
         "@deepseek-ai/dsh-base",
-        "@deepseek-ai/dsh-web-app",
-        "dsh-fractalmem"
+        "@deepseek-ai/dsh-web-app"
       ]
```

### 4.4 `C:\dsdev\desktop.py`

```diff
-FC = Path(os.environ.get("FC_BIN") or r"C:\Users\admin\AppData\Local\FractalCode\app\fc.exe")
-SECRETS = Path(os.environ.get("FC_SECRETS_DIR") or r"C:\secrets")
-CLOSER_TOKEN = SECRETS / "closer.token"
-OLLAMA_KEY = SECRETS / "ollama.key"
-PYTHONW = Path(r"C:\miniconda3\pythonw.exe")
@@
-    "FRACTAL_HOST": "dsh",
@@
-def door_env() -> dict[str, str]: ...
-def _raise_door(): ...
@@
 ROWS = (
-    ("native-ollama", (CLOSER_PORT, DOOR_PORT), _raise_door),
     ("opencode-go", (8789,), _raise_relay),
     ("deepseek-official", (), None),
 )
```

Сохранить: `_raise_relay`, `window_env`, Job Object/снятие дочерних процессов, `window_running()`.
Не путать: `window_running()` различает процессы только по имени `DeepSeek Harness.exe`, которое использует и CLI.

### 4.5 `C:\dsdev\launch-desktop.cmd`

```diff
-start "" "C:\miniconda3\pythonw.exe" "C:\dsdev\desktop.py"
+start "" "C:\Python315\pythonw.exe" "C:\dsdev\desktop.py"
```

Проверено: `desktop.py` компилируется под 3.15.0 (`py_compile` OK). Работа `supervise()` под 3.15 **не проверена**.

### 4.6 `C:\dsdev\AGENTS.md`

Текущее содержимое — 5 строк указателя в битой кодировке. Заменить короткой действующей опорой; старые Fractal-правила не восстанавливать.

### 4.7 Порядок и возврат

1. Снять копии оригиналов в `C:\Users\admin\fractal-archive\config-rollback-20261110\`.
2. Положить рядом `restore-configs-20261110.ps1` — восстанавливает файлы без участия dsh.
3. Применять по одному: `package.json` → профиль → root → `desktop.py` → `launch-desktop.cmd`.
4. До переключения `launch-desktop.cmd` текущий вход остаётся рабочим.
5. Ручной вход пользователя: отдельный `launch-desktop-dsh.cmd` с прежними путями.

### 4.8 Проверки следующего этапа

- правильный путь запуска и обычный ответ модели (Flash, effort=max);
- `subagent_fork` и возврат результата;
- сохранение режимов полномочий и Job Object;
- отсутствие активных Fractal-MCP и `fc.exe` в выбранной цепочке;
- Conda не требуется для dsh (отдельно от других потребителей).

---

## 5. Незавершённое и следующий объём

**Не сделано намеренно:** удаление оригиналов, изменение живой цепочки, перезапуск dsh, uninstall Conda.

**Не проверено:** работа `supervise()` под Python 3.15; фактическая загрузка бандлов после правки `package.json`.

**Рекомендуемый следующий объём:** применить diff §4 пошагово с возвратом, прогнать проверки §4.8, доложить результат — и только затем отдельным решением удалять группу §3.

**Ограничение достоверности:** профиль модели и наследование effort описаны по метаданным конфигурации, не по серверной аттестации.
