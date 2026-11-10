# Проверки DSH-04 — команды и результаты

Все команды выполнены на ПК исполнителем. Ниже — фактический вывод.

## Ступень A: надзиратель на прежнем интерпретаторе (Conda 3.13)

```
> C:\miniconda3\python.exe C:\dsdev\desktop.py --dry
opencode-go: :8789 answers - not ours, left alone
deepseek-official: no process of its own

> C:\miniconda3\python.exe C:\dsdev\desktop.py --check
row                  ports                    state
opencode-go          8789                     up
deepseek-official    -                        no process (the difference of the supply)
window running: True

> C:\miniconda3\python.exe C:\dsdev\desktop.py --self-test
raise: True; take away: True
exit: 0
```

## Состав профиля (тестовый клон `profiles\zz-dsh04-test`, затем удалён)

```
> dsh --profile zz-dsh04-test --dump-config
dump length: 48681

fractalmem       0
fractal-graph    0
fractal-code     0
native-ollama    0

deepseek-official      2
deepseek-flash         2
opencode-go            1
sandbox-policy         2
agent-default-model    2
```

## Монтаж и запуск профиля

```
> dsh --profile zz-dsh04-test --help
Usage: dsh --profile web [options]
Serve the DeepSeek Harness browser UI.
... (справка приложения отдана без ошибок слоя)

> dsh --profile zz-dsh04-test --no-open --port 0
dsh web: http://127.0.0.1:58704/?token=...
(процесс жил 30 с, остановлен адресно по PID 17368)
```

## Ступень B: Python 3.15

```
> C:\Python315\python.exe -c "py_compile ... desktop.py"
OK

> C:\Python315\python.exe C:\dsdev\desktop.py --dry
opencode-go: :8789 answers - not ours, left alone
deepseek-official: no process of its own

> C:\Python315\python.exe C:\dsdev\desktop.py --check
opencode-go          8789                     up
window running: True

> C:\Python315\python.exe C:\dsdev\desktop.py --self-test
raise: True; take away: True
exit: 0
```

## Возврат

```
> restore.ps1 -Root %TEMP%\dsh04-restore-test
restored 7 файлов, ok: 7, failed: 0

> restore.ps1 -Root %TEMP%\dsh04-restore-test -Verify
OK  7/7

> контрольная сверка оригиналов после прогона
dsdev/package.json                             unchanged
dsdev/cordis.patch.yml                         unchanged
dsdev/profiles/desktop/package.json            unchanged
dsdev/profiles/desktop/cordis.patch.yml        unchanged
dsdev/desktop.py                               unchanged
dsdev/launch-desktop.cmd                       unchanged
dsdev/AGENTS.md                                unchanged
```

## Чего не проверяли

- работу изменённого профиля в **живом Electron-окне** (нужен перезапуск окна);
- полный `supervise()` под 3.15 (нужно закрытие окна);
- агентский ход (ответ/инструмент/fork) против изменённого профиля.
