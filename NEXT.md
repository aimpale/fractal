# Текущий ход Fractal — 12.11.2026

Локальный Git — `C:\Users\admin\fractal\repo`, ветка dev. Это единственный текущий адрес хода.

| Поле | Состояние |
|---|---|
| Цель хода | Первый прогон выявил Codex401/reconnect: Desktop не получал рабочий native-профиль. Исправлено, новая сборка поставлена; нужен повторный запуск Юрия через обновлённый ярлык. Шина/рефлексы после рабочей пробы |
| Активное поручение | нет |
| Принято | Поправка Codex51b9d4dc05ffb33a7cff6a3caaa89b5d59144fdf, dev merge8dfe9dec7e8e2ef5706932618ddfd94c31d2c181; ACCEPTANCE-codex-launch-20261112.md. Вид8477a3a, controller/store/память сохранены; их приёмки — отдельное основание |
| Запуск | Ярлык Fractal → dev/window-prototype/Fractal-codex-20261112/Fractal.exe; прежние data home/working directory, добавлен --codex-home рабочего профиля только для native Codex child. PRODUCT-build-20261112.json. Открытое пользовательское окно не останавливалось, live data не трогались |
| Рабочий контур | Окно Windows, реальные Codex/Grok/официальный dsh, живые модели/effort и native permissions; автоматическая проектная память v3 без ручного seed |
| Проверка |40tests,0failed,1общий native-test ignored. Контроль без CODEX_HOME воспроизвёл401; рабочий профиль completed.3реальных GUI/controller запроса прошли без Reconnecting; последний — опубликованным.exe со средой CreateEnvironmentBlock(bInherit=False), без терминальных переменных. Это fresh smoke-сессии, не новая проверка одного native ID после restart. Прежние native read/Stop/resume и memory evidence сохранены отдельно |
| Дизайн | По принятому кадру tabs-grain.png и брифу05eaec6b: браузерные вкладки, баблы/CTA, единая полоса процесса, сохранённый композер, живые provider/model/effort. Root просмотрел1600×1000 и1100×740, самостоятельно повторил37тестов и собрал release. Native ignored не запускался; protected code не менялся. Реальный permission detail остаётся текстом/JSON, synthetic цветной diff в продукт не переносится |
| Память | Dsh09fc принят как основа, не как готовая сдача; Sol439a1ea1681dfcf46839570bad93bfd46f05b6d6 закрывает происхождение/forget/restore/opaque IDs. Consumer подключён к правильному окну, старый inherited patch снят с маршрута |
| Граф | Source2e8a816ef7b39e2dd3338d1bf90d22d22fe5e3ed, dev merge379b2c6393ecef04803ab00f85177e213a4224c0; dev/sol/ACCEPTANCE-graph-20261112.md и GRAPH-build-20261112.json. Standalone [CLI](graph/README.md), dev/graph-runtime/bin/fgraph.exe.80тестов и4запроса по настоящему source; revocation2→0. Freshness отдельно от semantic completeness, unknown/partial сохранены |
| Процессы | Фоновая Sol /root/events_accepted завершила сдачу8477a3a; Root принял и поставил. Активных masters нет. Свои preview/cargo/rustc завершены. Launch/приёмка — dev/sol; прежние masters не возобновляются |
| Бумага | PRODUCT/MEMORY агностичны; функции сочетаются, нынешние исполнители не задают устройство продукта. Методика останавливает достаточную проверку, адресует закрытые выдачи по истории и убирает лишние копии. Текущий аудит dev/sol/AUDIT-paper-20261112.md; связи — [DEPENDENCIES](DEPENDENCIES.md), [window](window/README.md), [mem](mem/README.md), [graph](graph/README.md) |
| Уборка | Источник PRODUCT/общая методика/Sol исправлен. Ранее10targets/5worktrees:28,278ГБ файлов и24,350ГБ прироста свободного места. После graph дополнительно убраны1,228ГБ cache,3worktrees,4derived indexes и старый executable; прирост1,050ГБ. Доставленные артефакты/refs/evidence сохранены. Текущие consumers/события очистки — dev/sol/BUILD-retention-20261112.md |
| Рамки MVP | Память schema3/legacy граница сохранены. Ручное сжатие из окна, вложения, музыка и следующие слои не подключены; shortcuts не изображают успех. Точные списки/выбор моделей, усилий, проектов и сессий доступны дизайнеру через typed bindings |
| Исследования | fractal-recon-20261112.zip изучен:3REPORT и относящиеся пробы/outputs. Решение dev/sol/DECISIONS-recon-20261112.md;67файлов, SHA в inventory. Sol воспроизвёл fencing ABA в cache probe. Первый graph поставлен; control архитектурно подготовлен, codebox/общий cache/Node не оправданы новым consumer. Mini-obs пауза |
| Main/GitHub | Main cf70bf4adfde6e465b5330455da9cbb9477ba251 не двигался. Remote нет. По последнему решению Юрия GitHub сохраняется для дальнейших ходов: не подключаться, не менять и не удалять репозиторий/связанные данные, remote не добавлять. Работа локально в dev; выпуск отложен |
| Следующий ход | Перезапустить Fractal через обновлённый ярлык и проверить Codex на своей задаче; старое окно не обновляется на ходу. После успешной пробы Root закрывает trial rollback/source/cache, затем обсуждаем шину/рефлексы.11PPM остаются отдельным долгом автоматического запрета удаления без пояснения; обхода нет. Текущее состояние dev/sol/STATE.md |

Владелец текущего состояния — Sol. Новая задача, source/consumer/config/data change,
приёмка или отмена обновляют этот адрес и относящиеся связи в том же законченном ходе.
