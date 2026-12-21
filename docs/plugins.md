# Feature plugin API — proposal

Status: deferred at the user's request (2026-12-21). Retained for possible
future discussion; no plugin runtime, public API or new dependency is
implemented. Resume only if requested.

The draft explores adding features such as buttons, actions and panels
without modifying DragonStash itself.

## Author experience

A plugin is a directory containing `plugin.json` and an entry script.
Proposed authoring language: JavaScript, with TypeScript declarations for
completion and type checking. The language/runtime choice is still open.

One command supplies the behavior; one or more contributions expose it as a
button or menu item. DragonStash creates the native GTK controls, handles
focus and accessibility, and applies Compact styling.

Illustrative API, not an available SDK:

```json
{
  "id": "example.review",
  "name": "Review tools",
  "version": "0.1.0",
  "apiVersion": 1,
  "entry": "main.js",
  "capabilities": ["selection.read", "library.personal-tags.write"]
}
```

```js
export async function activate(api) {
  await api.commands.register("mark-reviewed", async (context) => {
    await api.library.addPersonalTags(context.selection, ["reviewed"]);
    await api.ui.notify("Marked as reviewed");
  });

  await api.ui.addButton({
    id: "review-button",
    location: "inspector.actions",
    label: "Mark reviewed",
    icon: "check",
    command: "mark-reviewed",
    enabledWhen: { source: "local", minSelection: 1 }
  });

  await api.ui.addMenuItem({
    id: "review-menu",
    location: "item.context",
    label: "Mark reviewed",
    command: "mark-reviewed",
    enabledWhen: { source: "local", minSelection: 1 }
  });
}
```

IDs are namespaced by plugin ID. Registration ownership is automatic:
disabling or reloading a plugin removes its controls, handlers and
subscriptions. A handler failure is shown through the existing status/error
UI and does not leave a button permanently busy.

## API surfaces

| Surface | First version | Later |
|---|---|---|
| Commands | Register async handlers; invoke once per click; busy/disabled state | User-assigned shortcuts |
| UI | Buttons in `inspector.actions`; entries in `item.context` and `app.menu`; status messages | Viewer/library toolbar slots, inspector sections, pages |
| Context | Captured local selection and page; opaque item references | Online-post contexts with separate capabilities |
| Library | Read selected metadata; add/remove personal tags | Notes, collections, paged queries and exports |
| Events | Selection changed, library opened/closed, subscribed item changes | Import/download lifecycle events |
| Settings | Plugin-owned JSON values and a small schema of fields | More field types |
| Lifecycle | Enable, disable, reload, logs and errors | Distribution and updates |

Buttons and menus refer to the same command registry. Visibility and
enablement use a small documented condition schema, evaluated by the host;
rendering never waits for a plugin callback.

Later panels use a declarative tree of existing controls: text, rows,
buttons, toggles, choices, inputs and progress. Plugins update component
IDs and receive events. They do not receive GTK objects, arbitrary CSS,
Blueprint or access to the widget hierarchy. New placements need a Compact
layout decision before implementation.

## Execution and data contract

- Keep the public API independent of the runtime. Use versioned, bounded
  request/response messages with IDs and explicit errors.
- Prefer a host-controlled script worker process, away from the GTK thread.
  GTK rendering and contribution ownership stay in the application.
  A process alone is not a security sandbox.
- Before selecting a runtime, prove module loading, cancellation, bounded
  execution and native/Flatpak packaging with a tiny script. A bundled
  JavaScript engine is the proposed approach; it must not require a user's
  system Node installation. Approve the runtime dependency before adding it.
- The runtime exposes the documented host bridge. Capability checks happen
  in the host, not just in SDK helpers. The first version does not expose
  raw filesystem, process, network, database or credential access.
- Invocation context captures the library session and item references at
  click time. Writes validate that context and item revisions; a changed
  selection must never redirect a running operation to different files.
  Library switches invalidate outstanding session-bound requests.
- Writes use existing library validation and transactions, then refresh
  affected models, counts and inspector content. A failed operation returns
  an error rather than optimistically claiming success.
- Plugin work has message, memory and execution limits. A stopped worker
  cancels pending work where possible; already committed writes remain
  committed. Do not automatically replay mutations after timeout/restart.
- Coalesce selection events and bound metadata batches. Never call plugins
  for each thumbnail frame or expose the entire library by default.
- Private plugin settings live under the app's XDG data/config locations,
  including Flatpak's app-private locations, rather than inside the stash.
- Reject unsupported API major versions before activation. Unknown methods,
  invalid conditions and malformed UI descriptions return explicit errors.

## Integration with this codebase

- `main.rs`: application lifecycle, main-menu contributions and library-session
  changes.
- `inspector.rs`: item-menu contributions, inspector buttons and selected-item
  context. The existing `edit` helper captures the current selection; an async
  plugin adapter must use the invocation's captured references explicitly.
- `widgets.rs`: render contributions using the shared controls. Adapt validated
  icon identifiers to the existing icon set rather than passing arbitrary
  names to its panic-on-unknown lookup.
- `engine.rs` / `organize.rs`: background operations and validated library
  mutations; no GTK objects cross this boundary.
- `preferences.rs`: reuse settings rows for plugin configuration and lifecycle
  controls after choosing their placement.
- Proposed new `plugins` module: manifest validation, command/contribution
  registry, lifecycle, protocol and host API. Split it further only as needed.

## Staged delivery and acceptance

1. **Agree on the contract.** Confirm the first UI locations and authoring
   language. Define manifest, command, context and error schemas. Choose
   initial limits during the runtime/Flatpak spike.
2. **Prove the vertical slice.** Load a local plugin, register “Mark reviewed”,
   show an inspector button and matching item-menu entry, and apply a personal
   tag through the host. Both controls invoke the same handler exactly once.
3. **Make lifecycle reliable.** Add enable/disable/reload, bounded execution,
   cancellation, logs and version checks. Verify unload removes every control
   and event handler, and a hung/crashed plugin does not freeze the window.
4. **Add reusable feature UI.** Settings schemas and inspector sections first;
   extend to toolbar buttons and pages only for concrete plugin use cases.
   Verify keyboard access, narrow layouts, light/dark themes and 2× scaling.
5. **Publish the SDK.** Type declarations, API reference, a minimal button
   example and one useful plugin. Compatibility tests cover supported
   manifests and protocol versions.

Use temporary libraries and mocked services throughout. Test malformed
messages, denied capabilities, duplicate IDs, selection changes during a
write, library switches, late replies after unload, and plugin exceptions.
The first native and Flatpak fixtures must work without network access.

The first implementation should stop at the working button/menu vertical
slice, then evaluate the author experience before expanding the API.
