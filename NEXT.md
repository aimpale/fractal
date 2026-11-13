# Текущий ход Fractal — 13.11.2026

Локальный Git — C:\Users\admin\fractal\repo, ветка dev. Единственный текущий
адрес хода; холодная передача — dev/sol/STATE.md.

| Поле | Состояние |
|---|---|
| Цель | Общий CLI и окно над одним владельцем исполнения; полезная general work вместо invoice-only proof; системный аудит, исправления сохранности, согласованная бумага и уборка |
| Активное поручение | [SOL-common-cli-ui-20261113](tasks/SOL-common-cli-ui-20261113.md) |
| Принятое направление | Общий пользовательский и технический вход с роутингом, агностичные функции и native diff в адаптерах. Общий ACP/MCP не выбран; собственные протоколы поставщиков сохраняются |
| Архитектурный кандидат, ещё не принят | Rust execution / per-home demand-started host, GUI и fractal.exe как клиенты Windows named pipe. Direct Codex/Grok/official dsh; новая явная private Codex read-only→dsh workspace-write whole-task session. Viewer close не отменяет разрешённый фон; owner crash даёт unknown без replay |
| Исполнение backend | Dsh остановился без сдачи; WIP5fb07fae сохранён. Новый checkpoint74b7bb6 прошёл88executiontests; Rootrealwork получил правильный artifact14, но pipelineFAIL/noReturn: scope check на workerTMP и inheritedCLIstdio handles выявлены и исправляются. Старыйwork не replay/reset. Следующий новый build проходит no-model pipe proof, direct3/read/clean-resume/Stop и2general jobs. Новых Dsh/backend Grok masters нет |
| UI | Принятый ZIP13f08a28… — референс, не patch. Fresh native Grok работает только над тремя Slint файлами; композер и окружение защищены. Итоговый UI/native/build proof ещё не получен |
| Уже принято в этом ходе | Tooling aa3fb4c9c04a155d2856d0cc37c5f63d84b53bdf, merge374372a, Root75tests/formal0errors. Graph6f47191c21317b936f1598b5b305cd95312488e6, merge9fdf1c3,97tests/release и Root11fresh-fixture checks. Приёмки — system-audit-20261113/ACCEPTANCE-{tools,graph}.md |
| Native evidence | Прежний control d7b1d1b принят60tests/real artifact304.30/same-thread continuation. Новые direct markers и один return milestone Dsh не заменяют приёмку нового host. Codex reported0.167.2; критическая public-source дельта сверена, local binary→upstream build attestation unknown |
| Текущая пользовательская поставка | Desktop Fractal.lnk→dev/window-prototype/Fractal-diagnostics-20261112/Fractal.exe, source1fa8a642dfb40ee3a5f3bf237a91f20e4b9431b4, SHA494884ec61c62c2750e5463027372aed7f0b37344330cd6bb5be161317bd10d8. Живые окно/данные не читались и не останавливались; новый host к ним не подключается |
| Новая поставка | После приёмки — fractal.exe + fractal-window.exe вне build cache, новый explicit fresh home и отдельный preview shortcut. Старые Fractal.lnk/Fractal-data сохраняются; in-place migration не разрешена |
| Память | Автоматическая schema3 — существующий MVP, не полный замысел. Исследование44источника/30выводов принято. Сейчас исправляются readonly DB/WAL/SHM admission, correction, housekeeping notice, snapshot registration, redaction и quoted controls; source origin direct/reference/delegated/system различим на prepare/finish/store |
| Гигиена | User config fix проверен;44historical small files иcontrol cache удалены,1216762821logicalB. cleanup-20261113/RESULT.json. Один Windows target удерживается только текущими Rust проверками, один явный Cargo writer; после release/proofs/поставки убрать |
| Бумага и выход | Root сверяет смысл, инструкции, зависимости и фактические механизмы. Техническое описание уже проверенной системы — на рабочий стол Юрия. Факты исполнения и отложенные гипотезы не смешивать |
| Границы | Main cf70bf4adfde6e465b5330455da9cbb9477ba251, remotes0. GitHub сохраняется без подключения/изменений; private/.codex*/live data закрыты. Python/Conda migration, лицензирование, mini-obs и новые стековые гипотезы отложены |

Итог текущего поручения появится в dev/sol/ACCEPTANCE-common-cli-ui-20261113.md
после проверки целого. До этого host/mem/UI не объявляются готовыми по отчёту или
одному успешному запросу. Закрытые выдачи адресуются точным Git commit/path в
[SOURCES](SOURCES.md); они не являются командами возобновить старых исполнителей.
