# Текущий ход Fractal — 12.11.2026

Локальный Git — `C:\Users\admin\fractal\repo`, ветка dev. Это единственный текущий адрес хода.

| Поле | Состояние |
|---|---|
| Цель хода | Аудит бумаги, методики, инструкций и закрытых материалов; затем Windows-приёмка дизайна, сведение и пользовательская проба из окна. Обсуждение шины/рефлексов следует после этой пробы |
| Активное поручение | нет |
| Принято | Исправления UX/backend203c55d982cd91a1de6705e5c6d38a813a583a28, dev merge0fea831a09cc4c6a63a7a8870c395d5a8addbec1; приёмка dev/sol/ACCEPTANCE-ux-backend-20261112.md. Ранний MVPbc0ccde и его приёмка сохраняют историю |
| Запуск | Ярлык Fractal на рабочем столе; dev/window-prototype/Fractal/Fractal.exe; отдельные данные dev/window-prototype/Fractal-data. Manifest dev/sol/PRODUCT-build-20261112.json |
| Рабочий контур | Окно Windows, реальные Codex/Grok/официальный dsh, живые модели/effort и native permissions; автоматическая проектная память v3 без ручного seed |
| Проверка | 33 window regressions;6 настоящих native-ходов через Ui: read tool/Stop каждого CLI, затем тот же native ID и draft всех3 после restart. Windows UI self-test exit0 ждёт actual catalog и проверяет callbacks. Mem не менялся; прежние65 core/source/restore/dictionary/default-auto проверки сохраняют отдельное основание |
| Дизайн | Юрий считает текущую вёрстку несоответствующей. Sol её не переделывает; полный Desktop BRIEF-GrokBot-window-design-20261112.md + Fractal-design-handoff-20261112.zip передают исправленный source, approved Moon Silver0eb1a6f и снимки. По сообщению Юрия Grok Bot уже занят дизайном; сдача ещё не получена |
| Память | Dsh09fc принят как основа, не как готовая сдача; Sol439a1ea1681dfcf46839570bad93bfd46f05b6d6 закрывает происхождение/forget/restore/opaque IDs. Consumer подключён к правильному окну, старый inherited patch снят с маршрута |
| Граф | Source2e8a816ef7b39e2dd3338d1bf90d22d22fe5e3ed, dev merge379b2c6393ecef04803ab00f85177e213a4224c0; dev/sol/ACCEPTANCE-graph-20261112.md и GRAPH-build-20261112.json. Standalone [CLI](graph/README.md), dev/graph-runtime/bin/fgraph.exe.80тестов и4запроса по настоящему source; revocation2→0. Freshness отдельно от semantic completeness, unknown/partial сохранены |
| Процессы | Dsh завершён02:04:24Z, Grok CLI02:34:39Z, оба exit0. Сдачи1935d64 и7762f9e сохранены; окончательная проверка/исправления Sol приняты. Эти masters не запускать повторно; процессы графа не оставлены |
| Бумага | PRODUCT/MEMORY агностичны; функции сочетаются, нынешние исполнители не задают устройство продукта. Методика останавливает достаточную проверку, адресует закрытые выдачи по истории и убирает лишние копии. Текущий аудит dev/sol/AUDIT-paper-20261112.md; связи — [DEPENDENCIES](DEPENDENCIES.md), [window](window/README.md), [mem](mem/README.md), [graph](graph/README.md) |
| Уборка | Источник PRODUCT/общая методика/Sol исправлен. Ранее10targets/5worktrees:28,278ГБ файлов и24,350ГБ прироста свободного места. После graph дополнительно убраны1,228ГБ cache,3worktrees,4derived indexes и старый executable; прирост1,050ГБ. Доставленные артефакты/refs/evidence сохранены. Текущие consumers/события очистки — dev/sol/BUILD-retention-20261112.md |
| Рамки MVP | Память schema3/legacy граница сохранены. Ручное сжатие из окна, вложения, музыка и следующие слои не подключены; shortcuts не изображают успех. Точные списки/выбор моделей, усилий, проектов и сессий доступны дизайнеру через typed bindings |
| Исследования | fractal-recon-20261112.zip изучен:3REPORT и относящиеся пробы/outputs. Решение dev/sol/DECISIONS-recon-20261112.md;67файлов, SHA в inventory. Sol воспроизвёл fencing ABA в cache probe. Первый graph поставлен; control архитектурно подготовлен, codebox/общий cache/Node не оправданы новым consumer. Mini-obs пауза |
| Main/GitHub | Main cf70bf4adfde6e465b5330455da9cbb9477ba251 не двигался. Remote нет. По последнему решению Юрия GitHub сохраняется для дальнейших ходов: не подключаться, не менять и не удалять репозиторий/связанные данные, remote не добавлять. Работа локально в dev; выпуск отложен |
| Следующий ход | Принять сдачу дизайна на Windows с сохранением backend/памяти, свести принятый результат и поставить рабочее окно для пробы Юрия. После пробы обсудить шину/рефлексы по dev/sol/PROPOSAL-work-cycle-20261112.md; это набросок, не утверждённая реализация. Нового master/исследования нет. Текущее состояние dev/sol/STATE.md |

Владелец текущего состояния — Sol. Новая задача, source/consumer/config/data change,
приёмка или отмена обновляют этот адрес и относящиеся связи в том же законченном ходе.
