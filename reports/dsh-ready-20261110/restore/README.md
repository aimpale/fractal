# Запуск и возврат — текущая точка

## Штатный запуск

```
C:\dsdev\launch-desktop.cmd
```

Полный несекретный код launcher (`C:\dsdev\launch-desktop.cmd`, 418 байт, SHA256 `D532E44894D93DE9C00DFB5FF816F46110243388A7CBD0C40FF1FBF15771560B`):

```bat
@echo off
rem One desktop, one life: the supervisor raises the provider doors, opens the
rem window and takes the doors away when it closes (C:\dsdev\desktop.py).
rem pythonw has no console, so nothing here can outlive this file as a window.
set DSH_HOME=C:\dsdev
set FRACTAL_HOST=dsh
set NATIVE_GATEWAY_TOKEN=local
set PYTHONUTF8=1
set PYTHONIOENCODING=utf-8
start "" "C:\Python315\pythonw.exe" "C:\dsdev\desktop.py"
```

Хеш сверен по фактическим байтам файла; третья группа `D532...15771560B` заканчивается на `0FF`, а не `0FFF` (в редакции DSH-05 в README была лишняя 65-я hex-цифра — это было свидетельство, а не файл).

`FRACTAL_HOST` и `NATIVE_GATEWAY_TOKEN` — исторические имена окружения; ни одна запись действующей композиции их не читает (relay читает только `OC_RELAY_PORT`, провайдер `native-ollama` удалён). Оставлены как есть, чтобы не менять проверенный launcher без пользы.

Что происходит при запуске (по коду `desktop.py` и `desktop.log` 11:34:30): надзиратель создаёт job-объект kill-on-close, поднимает только `opencode-go` relay (`node opencode_relay.mjs`, порт 8789), отмечает `deepseek-official` как провайдера без процесса, открывает окно `DeepSeek Harness.exe` и ждёт его закрытия. При закрытии снимает поднятое.

## Рабочий возврат (эта точка)

```
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh05\working-20261110\restore-working.ps1
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh05\working-20261110\restore-working.ps1 -Verify
```

Состав и порядок проверок (DSH-06 R1):

1. **Манифест** `expected-SHA256.txt` ( рядом со скриптом) — ровно семь записей `SHA256  dsdev/<путь>`. Он выведен из опубликованного [`../hashes/after.txt`](../hashes/after.txt) DSH-05, а не из проверяемого источника. Битая строка, не-64-hex хеш, лишний/недостающий путь, отсутствующий или нечитаемый файл → exit 2, назначение не меняется.
2. **Источник** `dsdev/` рядом со скриптом: состав сверяется точно (семь файлов, без лишних), затем SHA256 каждого файла с манифестом. Перечисление идёт с `-Force`, поэтому скрытые файлы и файлы внутри скрытых каталогов тоже считаются лишними и дают exit 3, а не пропускаются. Пустой, неполный, лишний или изменённый источник → exit 3 до первой записи.
3. **`-Verify` только читает**: не создаёт каталогов и файлов. Отсутствующий файл или несовпадение байт в назначении → exit 4.
4. **Восстановление**: каталоги создаются только после проверок; после копирования каждый файл сверяется с манифестом; сбой → exit 5.

Коды выхода: `0` успех, `2` проблема манифеста, `3` проблема источника, `4` проблема назначения при `-Verify`, `5` запись/несовпадение после копирования. Скрипт не пишет логов; вывод — только stdout. Он не зависит от dsh, Python, npm, Conda и старых репозиториев и не возвращает удалённый Fractal.

Проверено на временных копиях Windows под Windows PowerShell 5.1: нормальные 7/7 (restore и последующий Verify), пустой источник, отсутствующий файл, лишний файл, изменённые байты, повреждённый и отсутствующий манифест, отсутствующее назначение при Verify, несовпадающий файл назначения при Verify, плохой источник при Verify, скрытый лишний файл и скрытый каталог с лишним файлом (обычный restore и Verify). Во всех отрицательных случаях дерево назначения до/после неизменно (снимок каталогов, размеров, mtime и хешей), а при корректном `-Verify` записей нет. 17/17 случаев.

Код скрипта — [`restore-working.ps1`](restore-working.ps1), манифест — [`expected-SHA256.txt`](expected-SHA256.txt). Рабочая копия с приватным источником `dsdev/` — `C:\Users\admin\fractal\control-dsh05\working-20261110` (те же три файла плюс источник).

## Исторический возврат (не рабочий после очистки)

```
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh04\restore.ps1
```

Возвращает конфиги **до** DSH-04 (с Fractal-MCP и дверью). После удаления `C:\fractalmem`, `C:\fractalcode` и Fractal-MCP эти записи будут ссылаться на отсутствующие пути. Это возврат «как было», а не действующий способ запуска.

## Независимый diff

`../diff/*.diff` — полные diff против сохранённых оригиналов, применимые к оригиналу и дающие ровно текущие файлы; обратное применение даёт оригиналы. Хеши — `../hashes/before.txt`, `../hashes/after.txt`.
