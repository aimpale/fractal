# Запуск и возврат — текущая точка

## Штатный запуск

```
C:\dsdev\launch-desktop.cmd
```

Полный несекретный код launcher (`C:\dsdev\launch-desktop.cmd`, 418 байт, SHA256 `D532E44894D93DE9C00DFB5FF816F46110243388A7CBD0C40FFF1FBF15771560B`):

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

`FRACTAL_HOST` и `NATIVE_GATEWAY_TOKEN` — исторические имена окружения; ни одна запись действующей композиции их не читает (relay читает только `OC_RELAY_PORT`, провайдер `native-ollama` удалён). Оставлены как есть, чтобы не менять проверенный launcher без пользы.

Что происходит при запуске (по коду `desktop.py` и `desktop.log` 11:34:30): надзиратель создаёт job-объект kill-on-close, поднимает только `opencode-go` relay (`node opencode_relay.mjs`, порт 8789), отмечает `deepseek-official` как провайдера без процесса, открывает окно `DeepSeek Harness.exe` и ждёт его закрытия. При закрытии снимает поднятое.

## Рабочий возврат (эта точка)

```
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh05\working-20261110\restore-working.ps1
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh05\working-20261110\restore-working.ps1 -Verify
```

Не зависит от dsh, Python, npm, Conda и старых репозиториев; `-Verify` только сравнивает. Код скрипта — [`restore-working.ps1`](restore-working.ps1), те же 51 строка, что проверены на временной копии (7/7).

## Исторический возврат (не рабочий после очистки)

```
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh04\restore.ps1
```

Возвращает конфиги **до** DSH-04 (с Fractal-MCP и дверью). После удаления `C:\fractalmem`, `C:\fractalcode` и Fractal-MCP эти записи будут ссылаться на отсутствующие пути. Это возврат «как было», а не действующий способ запуска.

## Независимый diff

`../diff/*.diff` — полные diff против сохранённых оригиналов, применимые к оригиналу и дающие ровно текущие файлы; обратное применение даёт оригиналы. Хеши — `../hashes/before.txt`, `../hashes/after.txt`.
