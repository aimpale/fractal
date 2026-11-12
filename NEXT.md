# Текущий ход Fractal — 12.11.2026

Локальный Git — C:\Users\admin\fractal\repo, ветка dev. Единственный текущий адрес хода.

| Поле | Состояние |
|---|---|
| Цель хода | Этап закрыт: бумага отредактирована, dev packet/verify/RO retention и исправленный formal gate приняты и сведены. UI-бриф/source pack и узкий research-бриф готовы на Desktop. Полная cache automation и снятие внешнего deny не объявляются выполненными |
| Активное поручение | нет |
| Принятое направление | Общий пользовательский и технический CLI-вход Fractal с роутингом. Агностичные функции/критерии и неизбежный native diff в адаптерах; общий ACP/MCP не назначен. Договор вошёл в PRODUCT; dev tooling нынешнего этапа не общий product runner |
| Диагностика | Dsh182d8a5→Grok15d6d2e→Sol05b2832→Root1fa8a642dfb40ee3a5f3bf237a91f20e4b9431b4. Root139passed/4ignored/release; retired RPC error/ACK не завершает/не продвигает новую локальную попытку. ACCEPTANCE-diagnostics-20261112.md |
| Запуск окна | Desktop Fractal.lnk→dev/window-prototype/Fractal-diagnostics-20261112/Fractal.exe, SHA494884ec61c62c2750e5463027372aed7f0b37344330cd6bb5be161317bd10d8. Прежние data home/cwd/child-only Codex home сохранены. Live окно не останавливалось, user data не читались; новая сборка при обычном следующем запуске. PRODUCT-build-20261112.json |
| Backend MVP | Принят d7b1d1b5591ba98897a14a42e43b9acbf6e87fc5, dev merge13f761e2f9845a3b119b10f516d98fdc859915b6. Root60tests и независимая сверка native артефакта/Decimal304.30/result ID/same-thread continuation. [control](control/README.md), ACCEPTANCE-control-backend-20261112.md |
| CLI артефакт | dev/control-runtime/bin/fractal-control.exe,3167232B,SHAe9600cad3df1b06db3ec9fcc60c4f9606ebd76ad6c0451d05171a0a3102e4d50. Вне disposable cache; CONTROL-build-20261112.json. Это отдельный backend, к действующим оконным чатам ещё не подключён |
| Граница backend | Fresh private Codex0.167.1 origin + явный scoped workspace-write официальный dsh0.2.2-rc.1 worker, async ACK→durable return→same-thread continuation. Read-only worker/другие пары/shared/resume/daemon Unsupported. Native FS partial, atomic conditional turn/start не обещан. Нет второго model loop/универсального ACP/MCP |
| Текущие транспорты окна | Native Codex app-server и Grok/dsh ACP сохранены в прежнем UI. Это provider-specific входы, не выбор общей архитектуры Fractal. Перепроектирование из обсуждения не выполнялось |
| Память | REPORT+SOURCE-STATUS в dev/sol/memory-architecture-20261112 приняты Root;44источника/30выводов. Роли/труды/органы/масштабы/патенты/нейросетевая гипотеза различены; schema3 не весь замысел. Код памяти не переписывали |
| Memory/control seam | Logical work/native IDs, causal refs, scope/revision/authority и origin различимы. Автоматический return не становится direct-user memory командой; HostSession::prepare с user_authority=true не переиспользовать вслепую. Следующая memory польза — наблюдаемое применение/условия/коррекция после выбора отдельного приращения |
| Процессы | Архитектурные Sol-фронты и fresh dsh/Grok завершены. Final1d82e2a, dev mergece64537; Root61tests на Python315 и15независимых probes. Launches не повторять автоматически |
| Гигиена | Поставка/достаточные proofs вне build caches. Удаление control cache1,043,430,884B и Windows target14,854,089,366B отклонено automatic review blocked by policy, команда не запускалась; без обхода. Другие отказанные остатки:11PPM172,968,187B,helpers20,833B,diagnostics cleanup32,977B. BUILD-retention/DEBTS содержат владельцев/границы |
| Main/GitHub | Main cf70bf4adfde6e465b5330455da9cbb9477ba251 не двигался, remote нет. GitHub mutations/accounts/remotes/PR/tags не разрешены. Узкие чтения — AGENTS; память исследована локально, новых GitHub/внешних исследований не понадобилось |
| Следующий ход | Получить и обсудить UI/research результаты Grok Bot; следующее product приращение — general work request вместо invoice proof на прежней private native паре, затем окно как клиент одного authority. Системный аудит/стек, Python retirement и UI-интеграция требуют следующего цельного назначения. Вход чистой сессии — dev/sol/STATE.md |

Владелец текущего состояния — Sol. Холодная передача — dev/sol/STATE.md.
Закрытая выдача сохранена локальным Git13f761e2:tasks/SOL-control-study-20261112.md;
она не является текущим поручением.
Новая закрытая выдача: Git32eecf0119881a6591148e0becf5a84436037d75:
tasks/SOL-paper-delivery-hygiene-20261112.md. Приёмка —
dev/sol/ACCEPTANCE-paper-delivery-hygiene-20261112.md. Новый policy остаток:
13tiny files309940B; полный exception не сохранён до усечения,
поэтому detailed rationale неизвестна, её отсутствие у provider не доказано.
