# loveme

Objective: implement the project described in `docs/arq/` across its dependent phases.
Delivery: local work; verification uses the relevant Cargo and frontend checks.

## Specs

- S1: "todos las fases  independeientes y dependendientes esperar hasta acabar su dependiente y continuar"
- S2: "la interface quiero que sea  tipo omarchy ese nivel  de belleza y en terminal quiero colorido una belleza también"
- S3: "esos archivos o repos solo son guias es que como guiarnos para hacerlo aqui no meterlo"
- S4: "ademas veo que noe sta conectado aun el provider no  porque? porque pongo mensaje sy me responde lo mismo we" — desktop chat uses an actual provider by default, shows which provider is active, and reports provider errors instead of silently substituting the mock. Mock mode remains available and clearly labeled.
- S5: "ni siquiera tiene la opcion de customizado para mi me entiendes"
- S6: "os ea csutimizar incluso de como debe llamarme etc :)" — provide a persistent, editable preferred name that Loveme uses when addressing the user. With no name configured, do not invent one. Assumption for “etc”: include compact controls for reply language (automatic, English, Spanish) and conversational tone (warm, playful, direct), and apply them to real provider prompts.
- S7: "ademas la interface quiero que sea  tipo omarchy ese nivel  de belleza y en terminal quiero colorido una belleza también" — continue the Omarchy-inspired visual quality goal in the desktop and terminal interfaces.
- S8: "siga con el plan porfa........ con audio etc okay letsgo xd" — continue the roadmap through usable audio features, integrating phases in dependency order. Audio capture must be user initiated and previewed before sending for transcription.

## Tasks

- T1 (S1, inline/delegated): foundation, IPC and storage — in progress; security review pending.
- T2 (S1, delegated): mock provider and chat — initial IPC and persistent history implemented; streaming and cancellation pending.
- T3 (S1–S2, delegated): terminal interface — chat implemented, tasks in progress; desktop follows shared core.
- T4 (S1): tasks and reminders implemented; audio capture primitives and system context exist; user-facing audio integration, profile customization, and desktop workflow remain.
- T5 (S1–S3): verification and documented limitations — pending implementation.
- T6 (S4, S6): provider configuration and status, persistent user profile, and real chat personalization — delegated backend writer; active after mapping.
- T7 (S2, S5–S7): desktop visual redesign and profile controls — delegated UI implementation complete; runtime profile integration awaits T6.
- T8 (S8): audio capture/transcription/speech integration — delegated only after T6/T7 settle their shared app surfaces; pending.

## Log

- L1: "procede con multiagentes porfa hasta acabar y primero hacerme preguntas si necesitas okay"
- L2: "todos las fases  independeientes y dependendientes esperar hasta acabar su dependiente y continuar"
- L3: "ademas la interface quiero que sea  tipo omarchy ese nivel  de belleza y en terminal quiero colorido una belleza también"
- L4: "autorizo pero espera esos archivos o repos solo son guias es que como guiarnos para hacerlo aqui no meterlo me entiendes digo no asi es mas limpio we"
- IPC and SQLite are implemented initially. Tests for storage pass; socket integration requires an environment that permits Unix sockets. SQLite path substitution by a process of the same UID remains a limitation.
- Mock chat and task creation, listing and completion are connected through IPC and SQLite. Idempotency, pagination, restart persistence and shutdown have focused coverage. Formatting and workspace Clippy pass. Real provider, scheduling and GUI remain pending.
- One-shot UTC reminders persist, survive restarts, retry failed notifications, and have an IPC test using a fake notifier. Real desktop notifications, time zones and recurrence remain unverified or unimplemented. Memory integration and the OpenRouter adapter are in progress.
- L5: "ademas veo que noe sta conectado aun el provider no  porque? porque pongo mensaje sy me responde lo mismo we"
- L6: "ni siquiera tiene la opcion de customizado para mi me entiendes"
- L7: "os ea csutimizar incluso de como debe llamarme etc :)"
- L8: "siga con el plan porfa........ con audio etc okay letsgo xd"
- L9: Provider research verified OVHcloud documents anonymous speech-to-text using its OpenAI-compatible audio transcription API; audio is a cloud operation and must remain user initiated.
- T7 evidence: UI writer observed RED then GREEN for profile normalization; `pnpm test` and `pnpm run build` pass. Parent reran `pnpm test` successfully. UI provider state labels Mock as simulated and cloud providers as remote.
