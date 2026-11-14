<!-- GENERATED from repo/project.json; edit canonical data, then run python tools/project_truth.py --write. Check: python tools/project_truth.py --check. -->

# Fractal

Fractal сохраняет работу, знания и полезный опыт при смене проекта, сессии и
исполнителя. Окно и общий CLI обращаются к одному владельцу исполнения; native
различия Codex, Grok и официального dsh сохраняются в адаптерах.

Вход — [NEXT](NEXT.md) и
[восстановление по условию](method/README.md#обязательный-вход-по-условию).

Текущая поставка, её source, пределы и остаток — в [PROJECT](PROJECT.md) и [NEXT](NEXT.md), построенных из project.json.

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
аккаунтов/remote; действующие границы чтения/действий — в AGENTS.
