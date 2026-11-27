# Fractal

Рабочий исходник системы. [Дизайн окна и его предпросмотр](window/README.md#предпросмотр-текущего-дизайна) используют один вход `window/r4/ui/app.slint`. [Стык окна и host](window/README.md#стык-дизайна-и-host) описывает изменения с обеих сторон IPC. Полная offline-сборка выполняется через `build.ps1`, который принимает `-TargetDir` для внешнего каталога сборки. Версию сборки сверяют с Git-редакцией и паспортом.

[Разработка Fractal](../../main2/repo/paper/ENTRY.md) · [Использование конкретной версии](../../main2/repo/paper/06-operational/README.md)

## Исходники по компонентам

- [`window`](window/README.md) содержит интерфейс Slint, проекцию состояния и отправку команд.
- [`execution`](execution/README.md) содержит host, IPC, логические сессии, журнал и нативные подключения. [`control`](control/README.md) ведёт поручения и адресованные результаты. [`mem`](mem/README.md) хранит память и её основания.
- [`graph`](graph/README.md) содержит самостоятельный CLI графа. [`codebox`](codebox/Cargo.toml) содержит библиотеку выполнения общей операции. [`packaging`](packaging/README.md) содержит проверку артефактов, резервное копирование и восстановление.

## Основной логотип

Редактируемый оригинал знака — [SVG](window/r4/assets/brand/fractal-mark-ds.svg). Для окна и ярлыка из него подготовлены [12 размеров PNG от 16 до 1024 пикселей](window/r4/assets/brand/png) и [ICO для Windows](window/assets/icon.ico). Выбор владельца закреплён в [каноне продукта](../../main2/repo/paper/03-canons/PRODUCT.md#основной-логотип).

Windows-сборка связывает готовый ресурс `window/assets/app.res`. При замене ICO обновите `assets/icon.ico` в `window` и `window/r4`, затем из каждого каталога выполните `rc /nologo /fo assets/app.res assets/app.rc` из Windows SDK.
