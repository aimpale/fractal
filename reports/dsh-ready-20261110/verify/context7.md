# Context7 — подключение и версионная проверка (DSH-05), 10.11.2026

## Что установлено

| Факт | Значение | Источник |
|---|---|---|
| Установленный dsh | `0.2.2-rc.1` (`@deepseek-ai/dsh-desktop`, ядро `@deepseek-ai/dsh`) | `dsh --version`, `app.asar/package.json`, `resources/runtime/primary-runtime/runtime.json` (`desktopVersion`) |
| MCP-клиент | `@deepseek-ai/dsh-mcp-client@0.2.2-rc.1`, зависимость активного профиля | `dsh plugin --profile desktop why @deepseek-ai/dsh-mcp-client` |
| Транспорты клиента | только `stdio` и `streamable-http` | схема конфигурации пакета (`lib/index.js`, union двух объектов) |
| До подключения | `Config.listConfigs name=@deepseek-ai/dsh-mcp-client` → `entries: []`, `total: 0` | живой Cordis Inspect |
| Context7 remote | `https://mcp.context7.com/mcp`, Streamable HTTP, работает без ключа | официальная документация upstash/context7 + проба |
| Инструменты сервера | `resolve-library-id`, `query-docs` | `tools/list` через установленный SDK и живой список инструментов сессии |
| OAuth Context7 | неприменим: у клиента только статические `headers` | схема конфигурации пакета |

## Что изменено

Один файл: `C:\dsdev\profiles\desktop\cordis.patch.yml`.

| | |
|---|---|
| Было | 3530 байт, SHA256 `6BBAC139B5904B308EE919A1F7BBBF491D0BF3019C7CA84B627F3FAA33A3CB58` |
| Стало | 3952 байт, SHA256 `17EEA25958B9880C1875F9A8B25A2728A850B067FFD2C1E9B2F9F46E24CF3737` (включает удаление устаревшего комментария о снятых bundles) |
| Копия «до» | `C:\Users\admin\fractal\control-dsh05\backup\cordis.patch.yml.before-context7` |

Добавлено в конец файла (существующие записи не тронуты):

```yaml
# Context7 (upstash/context7) — remote Streamable HTTP MCP.
# A new plugin is added only through `insert`: a bare id line would be taken as
# a patch of a non-existent entry and skipped.  No API key: remote works without
# one at the anonymous limit; the key would go through `!!js process.env...`.
- insert:
    - id: mcp-context7
      name: '@deepseek-ai/dsh-mcp-client'
      config:
        serverName: context7
        transport: streamable-http
        url: https://mcp.context7.com/mcp
```

## Активация (без перезапуска приложения)

Профиль перечитывается по HMR. Через несколько секунд после правки:

- `Config.listConfigs name=@deepseek-ai/dsh-mcp-client` → **одна** запись: `id: include:mcp-context7`, `patchId: mcp-context7`, `name: @deepseek-ai/dsh-mcp-client`, `status: schema`.
- В живой сессии появились инструменты `mcp__context7__resolve-library-id` и `mcp__context7__query-docs` — они доступны и вызваны ниже из этой же сессии.
- `C:\dsdev\desktop.log` новых строк не получил (надзиратель не перезапускался, relay не переподнимался).

То есть подключение действует в текущем окне, перезапуск для Context7 не потребовался.

## Проверка пользы на реальной библиотеке и версии

Выбрана библиотека, которая действительно исполняется в этом профиле: `zod` — зависимость установленного `@modelcontextprotocol/client`. В `profiles/desktop/pnpm-lock.yaml` и в `profiles/desktop/node_modules/zod/package.json` — **4.6.7**.

1. `resolve-library-id {libraryName: "Zod", query: "how to format validation errors with z.flattenError and z.treeifyError"}` → `/colinhacks/zod`, `Source Reputation: High`, `Versions: v3.24.2, v4.0.1, v4.3.6, v4.6.5, v4.6.7, v3.25.76`.
2. `query-docs {libraryId: "/colinhacks/zod/v4.6.7", query: "z.flattenError vs z.treeifyError: exact signatures and example output", language: "TypeScript"}` → фрагменты с якорем `Source: https://github.com/colinhacks/zod/blob/v4.6.7/packages/docs/content/error-formatting.mdx`:
   - `z.flattenError(error: ZodError): { formErrors: string[]; fieldErrors: Record<string, string[]> }`;
   - `z.treeifyError(error: ZodError): TreeifiedError` с полями `errors`, `properties`, `items`;
   - примеры: `formErrors: ['Unrecognized key: "extraKey"']`, `fieldErrors.username`, `tree.properties.favoriteNumbers.items[1].errors`.
3. Независимая сверка с официальным источником: `https://raw.githubusercontent.com/colinhacks/zod/v4.6.7/packages/docs/content/error-formatting.mdx` (HTTP 200) содержит те же разделы `z.treeifyError()` / `z.flattenError()`, те же примеры и тот же разбор `formErrors`/`fieldErrors`. Смысловых расхождений нет.
4. Ограничение: строки «Signature» в ответе Context7 — из APIDOC-разметки, на самой странице документации показано поведение и форма возврата, не объявление типа. Проверено соответствие поведения и примеров на теге `v4.6.7`, а не типовая сигнатура из `.d.ts`.

## Цена и границы

- Постоянная надбавка к каждому запросу: два инструмента со схемами (≈5.3 КБ JSON по замеру) и ≈713 байт instructions сервера в системном промпте.
- Без ключа — анонимный лимит Context7 (численно не опубликован), при превышении HTTP 429.
- Ключ не использовался и в файлы не записан. При необходимости — только `headers.Authorization: !!js '`Bearer ${process.env.CONTEXT7_API_KEY}`'` и переменная в окружении процесса.
- В запрос уходят `query`, `libraryName`/`libraryId`, IP; полные промпты и код — нет. Приватный код в запрос не включать.
- Context7 не гарантирует точную версию: отсутствующая версия отдаётся с пометкой. Поэтому версия проверяется по `Source`-URL, а не по названию библиотеки.

## Откат

Удалить блок `- insert:` с `mcp-context7` (или поставить строке `disabled: true`) и дождаться HMR; при необходимости — вернуть файл из `control-dsh05\backup\cordis.patch.yml.before-context7`.
