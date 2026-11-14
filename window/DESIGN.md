# Fractal workbench — 14 November 2026

Intent: Yuri moves between independent CLI conversations, reads long results,
attaches a file and continues the same task. The interface should feel like a
quiet working desk: dense navigation at the edges, a generous readable centre.

Domain: conversation, task, project directory, independent draft, native CLI,
continuation, observation, result, permission, background work.
Colour world: pale blue paper #E6EAF0, light shelter #F2F4F7, cool recess
#D8DEE8, graphite ink #1A2030, slate labels #636E81; at night #141A24,
#202938, #2C3748, #E6EAF0, #7F8898. These are accepted source tokens.
Signature: the accepted frameless 21px composer with fading hairline, quiet
work disclosures and contextual sea/grain, surrounded by a familiar workbench.
Defaults rejected: dashboard cards as navigation; technical summaries in the
conversation; settings and project controls appended around the composer.

Hierarchy: conversation leads at 15px; composer remains 21px; navigation and
controls 13px/450, selected 530; supporting text 12px, metadata 11px. Inter and
JetBrains Mono are retained deliberately. Weight, space and tone establish
hierarchy; no decorative accent. Depth uses subtle source surface shifts and
hairline separation, no drop shadows. Base spacing 4px, navigation insets 12px,
row height 36px, major section gap 20px. Small controls 7px radius, surfaces 12px.

## Ready-made basis

- dsh desktop reference: New/Search/workspaces with nested conversations.
- VS Code official sidebar UX: primary navigation, central work, secondary tools.
- Zed panel system: one selected auxiliary panel, explicit hide/return triggers.
- Slint 1.18.1 official custom-controls SideBar: reference-width/break-point and
  expanded state; adapted to 280px desktop sidebar and narrow overlay.
- Slint std-widgets ListView and ScrollView own scrolling/virtualisation.
- Slint PopupWindow owns outside click, native popup focus restoration and close.
- Lucide 0.468.0 SVG sources, ISC license; source path is assets/lucide.

Primary references: [VS Code sidebar UX](https://code.visualstudio.com/api/ux-guidelines/sidebars),
[Zed panel system](https://zed.dev/blog/new-panel-system),
[Slint 1.18.1 responsive SideBar](https://github.com/slint-ui/slint/blob/v1.18.1/docs/astro/src/content/docs/guide/development/custom-controls.mdx),
[Slint 1.18.1 ListView](https://github.com/slint-ui/slint/blob/v1.18.1/docs/astro/src/content/docs/reference/std-widgets/views/listview.mdx).
Context7 resolve→query covered `/slint-ui/slint/v1.18.1`, including PopupWindow
focus/close and scrolling contracts. Project-local interface-design and
frontend-design skills were applied to hierarchy, shared tokens, component
reuse, visual critique and the saved system. Their generic branding advice
does not override Fractal's accepted source design or familiar navigation.

## Function homes and triggers

| Function | Home | Trigger |
|---|---|---|
| New conversation | Left navigation | New session button |
| Search loaded conversation catalogue | Left navigation | Search field, Ctrl+K |
| Projects, create/open/no-project | Left navigation | Projects heading + button |
| Previous conversations | Nested navigation | Conversation row |
| Full message/history reading | Left module | History button |
| Conversation | Centre | Selected session/tab |
| Files | Composer attachment purpose | + button, attachment popup |
| CLI, model, effort | Accepted composer pickers | Their own picker |
| Current CLI mode, commands, effective settings | Conversation parameters popup | Sliders button in the conversation header |
| Background work | Observation pane | Right activity button |
| Theme and motion | Left bottom settings | Settings button |
| Help | Left bottom | Help button |
| Error/preparation/permission/recovery | Visible status + action | Details in the conversation parameters popup |
| System assistant P6 | Not implemented | No active imitation in the right rail |
| Multimedia and future modules | Not yet implemented | No active imitation |

Responsive: full sidebar at >=1200px, compact left rail below. Opening the
sidebar in narrow mode overlays the centre and preserves the same component,
search/scroll/expanded groups. The right pane overlays below 1360px. The centre
has a max reading width of 1056px; panels never reduce its usable width below
the narrow reading column. State is independent from layout visibility.

## Component intent checkpoints

- Sidebar: find previous task; conversation remains focal; source Palette;
  quiet same-hue surface, hairline edge; Inter 13px; 36px rows/12px inset.
- Icon buttons: expose stable homes without prose noise; foreground indicates
  selected; existing QuietButton supplies keyboard/focus/disabled states;
  Lucide 18px in 40px targets, source radius7.
- Popups: focused choice/task surface; source surface above canvas, line edge;
  13px title/12px detail; 16px inset; native popup close/focus restoration.
- Conversation inspector/observation: supporting facts by request; 13px labels/12px detail;
  20px section separation and standard ScrollView; no fake module state.

## Addressed Root review

The original provider/model/effort controls always remain in the accepted
composer row. A small down chevron marks the ready choice; unknown/loading and
known empty catalogues keep a disabled labelled control and an explicit reason.
No model/effort ID is generated for an empty catalogue. Native Slint Tooltip
and accessible description expose each disabled reason on its own control. The full reasons are
also readable in conversation parameters. QA render catalogues include the
selected IDs and the public input proof opens all three real pickers.

The right rail contains the implemented observation home only. Current CLI
inspection is a native popup opened from the conversation header, named
“Параметры разговора”. It does not claim to be the future system assistant.

Recovery inspection stores the RuntimeView basis from the same response.
An older or foreign host inspection cannot overwrite newer runtime/recovery.
With no active attempt, a current outcome must match host/connection/time and
native terminal source before it supersedes cached running. Failed remains
Failed, unknown/unrecognized remains Reconcile, and a fresh explicit interrupted
continuation keeps its exact kind and basis revision. This is window projection,
without a new backend API or automatic retry.

Before showing: inspect whole wide/narrow light/dark render for overlap,
contrast, focal hierarchy, signature preservation, consistent tokens, accessible
triggers and honest empty/error/permission states. Verify through actual public
Slint input events on owned offscreen windows. QA content stays labelled.
