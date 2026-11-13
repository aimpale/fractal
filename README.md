# Fractal

Fractal сохраняет работу, знания и полезный опыт при смене проекта, сессии и
исполнителя. Окно и общий CLI обращаются к одному владельцу исполнения; native
различия Codex, Grok и официального dsh сохраняются в адаптерах.

Вход — [NEXT](NEXT.md) и
[восстановление по условию](method/README.md#обязательный-вход-по-условию).

Локальная поставка запускается отдельным ярлыком **Fractal Preview** на рабочем
столе. Четыре executable — dev/window-prototype/Fractal-common-20261113,
данные — в новом отдельном home. Старые Fractal.lnk и данные сохранены.
Пользовательская проба ещё не подтверждена; приёмка и ограничения —
dev/sol/ACCEPTANCE-common-cli-ui-20261113.md.

- [Execution](execution/README.md) — общий CLI/окно, один host, доставка, права, история и recovery.
- [Окно](window/README.md) — запуск, native providers, представление и UI-договор.
- [Control](control/README.md) — ограниченная работа private Codex→scoped официальный dsh и возврат в ту же работу; подключена через execution.
- [Память](mem/README.md) — автоматический ordinary-chat путь; полный замысел — [MEMORY](MEMORY.md).
- [Граф влияния](graph/README.md) — отдельный CLI по исходникам с основаниями, актуальностью и явным непокрытым.
- [Инструменты разработки](tools/README.md) — проверка бумаги, ограниченный snapshot и retention inspect.
- [PRODUCT](PRODUCT.md) — стабильная агностичная основа; [method](method/README.md), [AGENTS](AGENTS.md) и [PARTICIPANTS](PARTICIPANTS.md) — методика, границы и функции.
- [Источники](SOURCES.md), [каталог](design/README.md), [зависимости](DEPENDENCIES.md) и [отложенное](OBLIGATIONS.md) — основания и условия продолжения.

Разработка ведётся локально в dev. Main — только по отдельному «да» Юрия на
точный commit. GitHub Fractal сохраняется без изменений/удаления и подключения
аккаунтов/remote; узкие исключения чтения — в AGENTS.
