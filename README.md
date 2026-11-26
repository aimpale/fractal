# Fractal

Рабочий исходник системы. Сборка из этого каталога выполняется через `build.ps1`. Версию выбранного файла или сборки сверяют с её Git-редакцией и паспортом.

[Разработка Fractal](../../main2/repo/paper/ENTRY.md) · [Использование конкретной версии](../../main2/repo/paper/06-operational/README.md)

## Основной логотип

Редактируемый оригинал знака — [SVG](window/r4/assets/brand/fractal-mark-ds.svg). Для окна и ярлыка из него подготовлены [12 размеров PNG от 16 до 1024 пикселей](window/r4/assets/brand/png) и [ICO для Windows](window/assets/icon.ico). Выбор владельца закреплён в [каноне продукта](../../main2/repo/paper/03-canons/PRODUCT.md#основной-логотип).

Windows-сборка связывает готовый ресурс `window/assets/app.res`. При замене ICO обновите `assets/icon.ico` в `window` и `window/r4`, затем из каждого каталога выполните `rc /nologo /fo assets/app.res assets/app.rc` из Windows SDK.
