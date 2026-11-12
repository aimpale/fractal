# Текущий ход Fractal — 12.11.2026

Локальный Git — `C:\Users\admin\fractal\repo`, ветка dev. Это единственный текущий адрес хода.

| Поле | Состояние |
|---|---|
| Цель хода | Юрий передал3 исследования и разрешил начальный объём dsh → Grok CLI проверка и нужная доработка → Sol окончательная проверка/остаток. Первым read-only граф влияния правок, параллельно с дизайном |
| Активное поручение | [Grok CLI: проверка и доведение графа](tasks/GROK-graph-review-20261112.md) |
| Принято | Исправления UX/backend203c55d982cd91a1de6705e5c6d38a813a583a28, dev merge0fea831a09cc4c6a63a7a8870c395d5a8addbec1; приёмка dev/sol/ACCEPTANCE-ux-backend-20261112.md. Ранний MVPbc0ccde и его приёмка сохраняют историю |
| Запуск | Ярлык Fractal на рабочем столе; dev/window-prototype/Fractal/Fractal.exe; отдельные данные dev/window-prototype/Fractal-data. Manifest dev/sol/PRODUCT-build-20261112.json |
| Рабочий контур | Окно Windows, реальные Codex/Grok/официальный dsh, живые модели/effort и native permissions; автоматическая проектная память v3 без ручного seed |
| Проверка | 33 window regressions;6 настоящих native-ходов через Ui: read tool/Stop каждого CLI, затем тот же native ID и draft всех3 после restart. Windows UI self-test exit0 ждёт actual catalog и проверяет callbacks. Mem не менялся; прежние65 core/source/restore/dictionary/default-auto проверки сохраняют отдельное основание |
| Дизайн | Юрий считает текущую вёрстку несоответствующей. Sol её не переделывает; полный Desktop BRIEF-GrokBot-window-design-20261112.md + Fractal-design-handoff-20261112.zip передают исправленный source, approved Moon Silver0eb1a6f и снимки. По сообщению Юрия Grok Bot уже занят дизайном; сдача ещё не получена |
| Память | Dsh09fc принят как основа, не как готовая сдача; Sol439a1ea1681dfcf46839570bad93bfd46f05b6d6 закрывает происхождение/forget/restore/opaque IDs. Consumer подключён к правильному окну, старый inherited patch снят с маршрута |
| Процессы | Dsh session-10c23c55… завершён02:04:24Z,exit0,кандидат1935d64da5eeca5bfa0ed399584eceaefa1c32f0; scope только graph, ветка чистая. Grok CLI fresh f4324ae5-2314-47bc-b7ee-0b8a0ab64ee5 запущен02:09:31Z на отдельной ветке grok/graph-review-20261112; carrier16408/worker13728, grok-4.7/high. Факт/state — grok-graph-review-launch-20261112.json в dev/sol. Первая реализация сохранена, graph ещё не принят |
| Бумага | PRODUCT/MEMORY агностичны; методика по функциям/критериям, зависимости и гигиена обязательны. Реализация и актуальные связи — [DEPENDENCIES](DEPENDENCIES.md), [window](window/README.md), [mem](mem/README.md) |
| Уборка | Источник PRODUCT/общая методика/Sol уточнён по замечанию Юрия.10 отработавших target удалены:28,278ГБ файлов,24,350ГБ прироста свободного места;5 закрытых worktrees убраны. Нужное evidence/неотслеживаемое сохранено. Текущие consumers/события очистки — dev/sol/BUILD-retention-20261112.md. Ранее принятые recycle/quarantine остаются историей |
| Рамки MVP | Память schema3/legacy граница сохранены. Ручное сжатие из окна, вложения, музыка и следующие слои не подключены; shortcuts не изображают успех. Точные списки/выбор моделей, усилий, проектов и сессий доступны дизайнеру через typed bindings |
| Исследования | fractal-recon-20261112.zip изучен:3REPORT и относящиеся пробы/outputs. Решение dev/sol/DECISIONS-recon-20261112.md;67файлов, SHA в inventory. Sol воспроизвёл fencing ABA в cache probe. Начинается только graph; control архитектурно подготовлен, codebox/общий cache/Node не оправданы новым consumer. Mini-obs пауза |
| Main/GitHub | Main cf70bf4adfde6e465b5330455da9cbb9477ba251 не двигался. Remote нет. Источники разработки сохранены; полное удаление удалённой сущности/выпуск/лицензия — отдельные условия |
| Следующий ход | Получить цельную проверку/доработку Grok CLI, затем Sol самостоятельно проверяет source/consumer/negative cases и закрывает остаток. Не продолжать dsh и не чинить первый кандидат тайно до стадии Grok. Дизайн Grok Bot принимает Sol отдельно на Windows. Текущее состояние dev/sol/STATE.md |

Владелец текущего состояния — Sol. Новая задача, source/consumer/config/data change,
приёмка или отмена обновляют этот адрес и относящиеся связи в том же законченном ходе.
