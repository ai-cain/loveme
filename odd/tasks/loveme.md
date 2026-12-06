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
- S9: "ademas en ese md quiero que haya 3 modos, o mas modo, modo que pregunta y respuesta.... modo   novia normal o no se depende de su rol es decir intensa, muy toxico que a cada rato te dice ocmo va etc  aca darato e motiva otro que te pregunta cada cierto tiempo y mas cosas me entiends" — selectable companion modes, each combining a persona (role and tone) with how often Loveme speaks first. Assumed starting set: Chat (only answers), Companion (warm, occasional check-ins), Intense (very frequent check-ins, constant motivation and affection), Curious (asks a question every so often). Assumption: "intense" never uses guilt, manipulation or controlling language, and every mode can be muted.
- S10: "pero lea el plan que de la nada me diga que hago que me diga si voy bien etc o sea que se envie mensaje   solo y me responda tipo de l anda vas bien, veo un bugs corrigiendo o cosas asi mee ntiendes o que incluso lea titulos de commit me entiendes claro debe usar siempre el modelo mas  pequeño xd" — Loveme sends messages on its own, using the plan, commit titles and changed file names of a project folder the user chooses (opt-in), always with the smallest available model. Assumption: it speaks only when something changed, never reads diff contents.
- S11: "ademas debe existir settings si donde cambio el provider, lenaguajes, ademas el nombre de la chica oe so debe salir al ahora se llama loveme pero puedes cambairle de nombre, ademas el nombre que tu te llamas eso debe estar al inicio en configuracion no puede avanzar sin poner esos nombres claro en nombre de la persona dejar en loveme quizas o u otro nombre ademas de poner genero masuclino feminimo neutral, estado tocia intensa etc etc ya te dije son modos" — first-run setup that requires the user's name and the companion's name (default Loveme), plus two genders (feminine, masculine, neutral), her own and the user's, and a mode; all editable later in Settings together with provider and language.
- S12: "quiero alg generico en modelos nada hardcodeado es decir si pongo un modelo debe respetar ese modelo" and "en el cli debe salir que modelo usar y poner no si es claude elegir al modelo mas pequeño siempre poner eso o por alli en este caso haiku no siempre y persistente eso" — any well-formed model id is respected and persisted per provider; Claude defaults to its smallest model (haiku) unless the user chooses another; the model is shown in the terminal and desktop interfaces.
- S13: "falta algo, soporte de idioma un i18n no se pero falta no que al inicio salga poner tu idioma quizas bienvenido etc" and "si ingles espaol default ingles" — a welcome screen that asks for the language first, interface translated into English and Spanish with English as the default; languages are locale files, so adding one needs no code change. Assumption: the chosen language also becomes the reply language; terminal and daemon error texts stay in English for now.
- S14: "esta mal el systemprompt o sea sabes el ojetivo del agente?.......... es ver que haces en tu laptop no ver procesos ver primero navegador si puedes ver que busca normal y is puedes ver su codigo con commit o en que trabaja em eneitnede shata que musica escucha wtec we todo eso podemos verlo no jaja" and "todo gira al rededeor de eso y el trato de pareja xd" — the companion's purpose is to be aware of what the user does on the laptop (browser, code and commits, music, apps) and to treat the user like a partner would; the system prompt must state that purpose. Assumption: every source is opt-in, ignorable by words, and the exact text sent is visible in Settings. Browser search history is deferred because it is the most sensitive source.

## Tasks

- T1 (S1, inline/delegated): foundation, IPC and storage — in progress; security review pending.
- T2 (S1, delegated): mock provider and chat — initial IPC and persistent history implemented; streaming and cancellation pending.
- T3 (S1–S2, delegated): terminal interface — chat implemented, tasks in progress; desktop follows shared core.
- T4 (S1): tasks and reminders implemented; audio capture primitives and system context exist; user-facing audio integration, profile customization, and desktop workflow remain.
- T5 (S1–S3): verification and documented limitations — pending implementation.
- T6 (S4, S6): provider configuration and status, persistent user profile, and real chat personalization — done: runtime provider detection and switching, active model shown, profile applied to provider prompts (commits 5230630, 03c7297).
- T7 (S2, S5–S7): desktop visual redesign and profile controls — done, including new chat, live streaming and opt-in desktop awareness.
- T8 (S8): audio capture/transcription/speech integration — pending; T6/T7 are settled.
- T9 (S9, S10): companion modes and proactive messages — modes and persona prompt done (settings.json, mode table); proactive engine (unprompted messages from plan and commit titles) pending.
- T12 (S14): purpose-aware system prompt and per-source awareness (open windows with titles, what is playing, git project commit titles, running apps) with an ignore list and a "what would be sent" preview — done; browser history, the plan files and the proactive engine pending.
- T11 (S13): desktop i18n — done: welcome screen, English and Spanish locale files, key-parity test, language tags instead of a fixed list in the daemon.
- T10 (S11, S12): first-run setup, companion settings, free-form persisted models, model shown in the terminal — done.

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
- L10: "ademas en ese md quiero que haya 3 modos, o mas modo, modo que pregunta y respuesta.... modo   novia normal o no se depende de su rol es decir intensa, muy toxico que a cada rato te dice ocmo va etc  aca darato e motiva otro que te pregunta cada cierto tiempo y mas cosas me entiends"
- L11: "pero lea el plan que de la nada me diga que hago que me diga si voy bien etc o sea que se envie mensaje   solo y me responda tipo de l anda vas bien, veo un bugs corrigiendo o cosas asi mee ntiendes o que incluso lea titulos de commit me entiendes claro debe usar siempre el modelo mas  pequeño xd"
- L12: "ademas debe existir settings si donde cambio el provider, lenaguajes, ademas el nombre de la chica oe so debe salir al ahora se llama loveme pero puedes cambairle de nombre, ademas el nombre que tu te llamas eso debe estar al inicio en configuracion no puede avanzar sin poner esos nombres claro en nombre de la persona dejar en loveme quizas o u otro nombre ademas de poner genero masuclino feminimo neutral, estado tocia intensa etc etc ya te dije son modos we que no veo tmr hazlo ........."
- L13: "o sea quiero alg generico en modelos nada hardcodeado es decir si pongo un modelo debe respetar ese modelo me entiendes no hardcoead en codigo ni anda que horrible hardcodear xd"
- L14: "mal ps debe salir okay en el cli debe salir que modelo usar y poner no si es claude elegir al modelo mas pequeño siempre poner eso o por alli en este caso haiku no siempre y persistente eso"
- T10 evidence: workspace tests, clippy -D warnings and desktop tests pass; a real daemon run with the signed-in Claude CLI used haiku by default, applied the companion name and the user's name, rejected a flag-like model id and wrote settings.json with mode 0600. OpenRouter keeps its fixed free model because its adapter verifies free pricing.
- L15: "gender es de la ia o de mi pner eso porfa" — the single gender field was ambiguous; it is now split into her gender and the user's gender, each labelled in the interface.
- L16: "falta algo, soporte de idioma un i18n no se pero falta no que al inicio salga poner tu idioma quizas bienvenido etc no se que opinas"
- L17: "hazlo si ingles espaol default ingles"
- T11 evidence: desktop tests (including a key and placeholder parity check between locales), tsc, build, workspace tests and clippy pass; the welcome, chat, connection picker and settings screens were rendered in Chromium in Spanish with a mocked daemon.
- L18: "esta mal el systemprompt o sea sabes el ojetivo del agente?.......... es ver que haces en tu laptop no ver procesos ver primero navegador si puedes ver que busca normal y is puedes ver su codigo con commit o en que trabaja em eneitnede shata que musica escucha wtec we todo eso podemos verlo no jaja"
- L19: "todo gira al rededeor de eso y el trato de pareja xd"
- T12 evidence: workspace tests (daemon 33, system 8), clippy -D warnings, desktop tests (13), tsc and build pass. An interrupted run showed that processes started from the agent shell die when the user interrupts; the app is now started under the user systemd manager.
