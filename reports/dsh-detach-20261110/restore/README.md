# Возврат изменённых конфигов

Оригиналы в эту сдачу не входят (частные конфиги). Они лежат на ПК:

```
C:\Users\admin\fractal\control-dsh04\originals\
C:\Users\admin\fractal\control-dsh04\SHA256SUMS.txt
C:\Users\admin\fractal\control-dsh04\restore.ps1
```

Восстановление (Windows PowerShell 5.1, не зависит от dsh):

```
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh04\restore.ps1
```

Проверка без записи:

```
powershell -ExecutionPolicy Bypass -File C:\Users\admin\fractal\control-dsh04\restore.ps1 -Verify
```

После восстановления прежний вход — `C:\miniconda3\pythonw.exe C:\dsdev\desktop.py` (старый `launch-desktop.cmd` тоже восстановится).
