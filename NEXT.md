# Текущий ход Fractal — 12.11.2026

Локальный Git — C:\Users\admin\fractal\repo, ветка dev. Единственный текущий адрес хода.

| Поле | Состояние |
|---|---|
| Цель хода | Новый автономный этап: закрыть разрешённую уборку после user config fix, принять recon/UI reference, выполнить общий CLI/oneauthority/generalwork и реальные UI поверхности, затем системный audit и согласованное закрытие |
| Активное поручение | [SOL-common-cli-ui-20261113](tasks/SOL-common-cli-ui-20261113.md) |
| Принятое направление | Общий пользовательский и технический CLI-вход Fractal с роутингом. Агностичные функции/критерии и неизбежный native diff в адаптерах; общий ACP/MCP не назначен. Договор вошёл в PRODUCT; dev tooling нынешнего этапа не общий product runner |
| Диагностика | Dsh182d8a5→Grok15d6d2e→Sol05b2832→Root1fa8a642dfb40ee3a5f3bf237a91f20e4b9431b4. Root139passed/4ignored/release; retired RPC error/ACK не завершает/не продвигает новую локальную попытку. ACCEPTANCE-diagnostics-20261112.md |
| Запуск окна | Desktop Fractal.lnk→dev/window-prototype/Fractal-diagnostics-20261112/Fractal.exe, SHA494884ec61c62c2750e5463027372aed7f0b37344330cd6bb5be161317bd10d8. Прежние data home/cwd/child-only Codex home сохранены. Live окно не останавливалось, user data не читались; новая сборка при обычном следующем запуске. PRODUCT-build-20261112.json |
| Backend MVP | Принят d7b1d1b5591ba98897a14a42e43b9acbf6e87fc5, dev merge13f761e2f9845a3b119b10f516d98fdc859915b6. Root60tests и независимая сверка native артефакта/Decimal304.30/result ID/same-thread continuation. [control](control/README.md), ACCEPTANCE-control-backend-20261112.md |
| CLI артефакт | dev/control-runtime/bin/fractal-control.exe,3167232B,SHAe9600cad3df1b06db3ec9fcc60c4f9606ebd76ad6c0451d05171a0a3102e4d50. Вне disposable cache; CONTROL-build-20261112.json. Это отдельный backend, к действующим оконным чатам ещё не подключён |
| Граница backend | Fresh private Codex0.167.1 origin + явный scoped workspace-write официальный dsh0.2.2-rc.1 worker, async ACK→durable return→same-thread continuation. Read-only worker/другие пары/shared/resume/daemon Unsupported. Native FS partial, atomic conditional turn/start не обещан. Нет второго model loop/универсального ACP/MCP |
| Текущие транспорты окна | Native Codex app-server и Grok/dsh ACP сохранены в прежнем UI. Это provider-specific входы, не выбор общей архитектуры Fractal. Перепроектирование из обсуждения не выполнялось |
| Память | REPORT+SOURCE-STATUS в dev/sol/memory-architecture-20261112 приняты Root;44источника/30выводов. Роли/труды/органы/масштабы/патенты/нейросетевая гипотеза различены; schema3 не весь замысел. Код памяти не переписывали |
| Memory/control seam | Logical work/native IDs, causal refs, scope/revision/authority и origin различимы. Автоматический return не становится direct-user memory командой; HostSession::prepare с user_authority=true не переиспользовать вслепую. Следующая memory польза — наблюдаемое применение/условия/коррекция после выбора отдельного приращения |
| Процессы | Предыдущие masters закрыты. Новые Sol6.1 ultra: recon review, UI reference/integration map, execution architecture. Dsh largefront запускается после coherent technical scope, старые launch IDs не resume |
| Гигиена | User config fix проверен: fresh и previously denied probes удалены; ещё43small files и1,043,430,884B control cache закрыты. Старый Windows target имеет конкретный новый consumer SOL-common-cli-ui-20261113, singleCargoWriter, cleanup после принятого release. dev/sol/cleanup-20261113/RESULT.json; прошлые denied receipts исторические |
| Main/GitHub | Main cf70bf4adfde6e465b5330455da9cbb9477ba251 не двигался, remote нет. GitHub mutations/accounts/remotes/PR/tags не разрешены. Узкие чтения — AGENTS; память исследована локально, новых GitHub/внешних исследований не понадобилось |
| Следующий ход | User разрешил выполнение автономно. Выбран oneauthority host/reusednative adapters, direct3providers и explicit fresh private Codex→dsh whole-task work через commonCLI и /work. Прототип UI не patch. После MVP системный audit; Python/licenses/main остаются отдельными отложенными действиями |

Владелец текущего состояния — Sol. Холодная передача — dev/sol/STATE.md.
Закрытая выдача сохранена локальным Git13f761e2:tasks/SOL-control-study-20261112.md;
она не является текущим поручением.
Новая закрытая выдача: Git32eecf0119881a6591148e0becf5a84436037d75:
tasks/SOL-paper-delivery-hygiene-20261112.md. Приёмка —
dev/sol/ACCEPTANCE-paper-delivery-hygiene-20261112.md. Новый policy остаток:
13tiny files309940B; полный exception не сохранён до усечения,
поэтому detailed rationale неизвестна, её отсутствие у provider не доказано.
