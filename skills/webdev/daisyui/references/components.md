# Components

A selection, built with `daisyui` 5.8.3 ([what was checked](checked.md)). Every class in an example below is used in [the sample page](../assets/sample/index.html) and has a rule in the CSS built from it. The other class names on this page, in its tables and its notes, were built from a second page made for the check. What a component does in a browser (opening, closing, focus) was **not** checked here: such statements are from daisyUI's documentation at the tag `v5.8.3` or from the HTML standard, and are marked *read*.

The pattern is the same throughout: one class names the component (`btn`), further classes choose a colour (`btn-primary`), a style (`btn-outline`), a size (`btn-sm`) or a part inside it (`card-body`). Tailwind's responsive prefixes work on them (`lg:drawer-open`, `sm:modal-middle`).

## Buttons

```html
<button class="btn">Moor</button>
<button class="btn btn-primary">Book a berth</button>
<button class="btn btn-outline btn-primary">Change dates</button>
<button class="btn btn-soft btn-primary">Add a note</button>
<button class="btn btn-ghost">Skip</button>
<a class="btn btn-link" href="#top">Read the rules</a>
<button class="btn btn-sm">sm</button>
<button class="btn btn-circle" aria-label="Add">+</button>
<button class="btn" disabled>Not open yet</button>
```

| Group | Classes |
|---|---|
| Colour | `btn-neutral`, `btn-primary`, `btn-secondary`, `btn-accent`, `btn-info`, `btn-success`, `btn-warning`, `btn-error` |
| Style | `btn-outline`, `btn-soft`, `btn-dash`, `btn-ghost`, `btn-link` |
| Size | `btn-xs`, `btn-sm`, `btn-md`, `btn-lg`, `btn-xl` |
| Shape | `btn-wide`, `btn-block`, `btn-square`, `btn-circle` |
| State | `btn-active`, `btn-disabled` |

- `btn` is a class and styles whatever carries it. Use `button` for an action and `a` with an `href` for navigation.
- Disable a real button with the `disabled` attribute. `btn-disabled` only changes how an element looks; on a link it needs `aria-disabled="true"` and `tabindex="-1"` as well, or the link still takes focus and still works.
- A button whose only content is an icon or a symbol needs an accessible name (`aria-label`).

## Messages and status

```html
<div role="status" class="alert alert-info"><span>Tide tables were updated.</span></div>
<div role="status" class="alert alert-success alert-soft"><span>Berth 4 is booked.</span></div>
<div role="alert" class="alert alert-error alert-vertical sm:alert-horizontal"><span>The booking failed.</span></div>
<span class="badge badge-primary badge-sm">Open</span>
<span class="loading loading-spinner loading-sm" role="status" aria-label="Loading"></span>
<progress class="progress progress-primary w-56" value="40" max="100">40%</progress>
<div class="skeleton h-4 w-40"></div>
<span class="status status-success" role="img" aria-label="Free"></span>
```

- `alert` takes a colour (`alert-info`, `alert-success`, `alert-warning`, `alert-error`), a style (`alert-soft`, `alert-outline`) and a direction (`alert-vertical`, `alert-horizontal`). The class draws a box. Whether a screen reader announces it depends on the `role` and on when the element enters the page, which is the page's own work. In ARIA, `role="alert"` is announced at once and `role="status"` when the reader is idle (*read*): keep `alert` for errors, as the examples do.
- The colour of an alert, a badge or a status dot must not be the only thing that tells one state from another: give it words or an accessible name.
- `skeleton` and `loading-spinner` move. In the built CSS the skeleton's `animation` and the spinner's animated image are inside `@media (prefers-reduced-motion: no-preference)`; nobody looked at either with the setting on.

## Card

```html
<article id="berths" class="card card-border bg-base-100">
  <div class="card-body">
    <h2 class="card-title">Berth 4</h2>
    <p>Twelve metres, shore power, fresh water.</p>
    <div class="card-actions justify-end">
      <button class="btn btn-primary" onclick="confirm_booking.showModal()">Book</button>
    </div>
  </div>
</article>
```

Parts: `card-body`, `card-title`, `card-actions`. Styles: `card-border`, `card-dash`. A size class (`card-sm` in the sample) changes the padding. The `card` rule sets no background: give the card `bg-base-100` or another surface.

## Modal

On the native `dialog` element:

```html
<dialog id="confirm_booking" class="modal modal-bottom sm:modal-middle" aria-labelledby="confirm_booking_title">
  <div class="modal-box">
    <h2 id="confirm_booking_title" class="text-lg font-bold">Book berth 4?</h2>
    <p class="py-2">The booking can be cancelled until noon.</p>
    <div class="modal-action">
      <form method="dialog">
        <button class="btn">Cancel</button>
        <button class="btn btn-primary" value="book">Book</button>
      </form>
    </div>
  </div>
  <form method="dialog" class="modal-backdrop"><button>Close</button></form>
</dialog>
```

- Open it with the element's own `showModal()` method, as the card's button above does. *Read*, from the HTML standard: a dialog opened that way is modal, the rest of the page is inert, Escape closes it, and a `form` with `method="dialog"` closes it when submitted. daisyUI supplies the look only.
- The second form, with `modal-backdrop`, covers the area outside the box so that a click there closes the dialog (*read*).
- Name the dialog with `aria-labelledby` or `aria-label`.
- Placement: `modal-top`, `modal-middle`, `modal-bottom`, `modal-start`, `modal-end`.
- daisyUI also documents a modal driven by a hidden checkbox, `modal-toggle` (*read*). Prefer `dialog`: a checkbox modal does not move focus or make the page behind it inert by itself.

## Form fields

```html
<fieldset class="fieldset">
  <legend class="fieldset-legend">Vessel</legend>
  <label class="label" for="vessel-name">Name</label>
  <input id="vessel-name" type="text" class="input validator" required minlength="2" />
  <p class="validator-hint">Give a name of two characters or more.</p>

  <label class="label" for="vessel-kind">Kind</label>
  <select id="vessel-kind" class="select">
    <option>Sail</option>
    <option>Motor</option>
  </select>

  <label class="label" for="vessel-notes">Notes</label>
  <textarea id="vessel-notes" class="textarea"></textarea>

  <label class="label"><input type="checkbox" class="checkbox" /> Shore power</label>
  <label class="label"><input type="radio" name="stay" class="radio" checked /> One night</label>
  <label class="label"><input type="checkbox" class="toggle" /> Send a reminder</label>

  <label class="label" for="vessel-mail">Email</label>
  <input id="vessel-mail" type="email" class="input input-error" aria-invalid="true" aria-describedby="vessel-mail-error" />
  <p id="vessel-mail-error" class="text-error">This address has no domain.</p>
</fieldset>
```

- Field classes: `input`, `select`, `textarea`, `file-input`, `checkbox`, `radio`, `toggle`, `range`. Each takes a colour (`input-error`, `range-primary`) and a size (`input-sm`).
- `fieldset` with `fieldset-legend` groups fields; `label` styles a label's text. The class does not bind a label to its field: the `for` attribute, or wrapping the input in the `label` element, does.
- `validator` colours a field from the browser's own validation of `required`, `minlength`, `type` and the like, and shows the `validator-hint` that follows it when the field is invalid (*read*). `input-error` colours a field you have validated yourself. Neither tells assistive technology anything: set `aria-invalid` and point `aria-describedby` at a text message, as the last field above does.
- The `input` class also goes on a wrapping `label` that holds a short text and a bare `input`, and `join` with `join-item` joins a field to a button:

```html
<label class="input">
  <span class="label">Call sign</span>
  <input type="text" />
</label>
<div class="join">
  <input class="input join-item" aria-label="Search berths" />
  <button class="btn join-item">Search</button>
</div>
```

## Navbar and menu

```html
<header class="navbar bg-base-100 shadow-sm">
  <div class="navbar-start">
    <a class="btn btn-ghost text-lg" href="#top">Harbour log</a>
  </div>
  <nav class="navbar-center" aria-label="Sections">
    <ul class="menu menu-horizontal">
      <li><a href="#berths">Berths</a></li>
      <li><a class="menu-active" href="#tides" aria-current="page">Tides</a></li>
    </ul>
  </nav>
  <div class="navbar-end"></div>
</header>
```

`navbar` has three parts, `navbar-start`, `navbar-center` and `navbar-end`. `menu` is a list of links, vertical unless `menu-horizontal` is added, with `menu-title` for a heading and `menu-active` and `menu-disabled` for item states. The state classes are visual: mark the current page with `aria-current` too.

## Drawer

A drawer wraps the whole page: the page goes in `drawer-content`, the side panel in `drawer-side`, and a hidden checkbox holds the open state.

```html
<div class="drawer lg:drawer-open">
  <input id="site-drawer" type="checkbox" class="drawer-toggle" />
  <div class="drawer-content">
    <label for="site-drawer" class="btn btn-ghost btn-square lg:hidden" aria-label="Open the menu">
      <span aria-hidden="true">&#9776;</span>
    </label>
  </div>
  <div class="drawer-side">
    <label for="site-drawer" class="drawer-overlay" aria-label="Close the menu"></label>
    <ul class="menu min-h-full w-64 bg-base-100">
      <li class="menu-title">Harbour</li>
      <li><a href="#berths">Berths</a></li>
      <li class="menu-disabled"><a aria-disabled="true">Charts</a></li>
    </ul>
  </div>
</div>
```

- A `label` whose `for` is the checkbox's `id` opens and closes the drawer; the `drawer-overlay` label closes it from outside (*read*). `lg:drawer-open` keeps the side panel open from the `lg` breakpoint up, and the button that opens it is hidden there with `lg:hidden`.
- `drawer-end` puts the panel on the other side (*read*).
- The state lives in a checkbox, so nothing moves focus into the panel or back, and Escape does nothing unless the page's own script handles it. Test it with a keyboard before relying on it; that was not done here.

## Tabs, table, list, tooltip, dock

```html
<div role="tablist" class="tabs tabs-border">
  <a role="tab" class="tab tab-active" aria-selected="true">Today</a>
  <a role="tab" class="tab" aria-selected="false">Tomorrow</a>
</div>
<div class="overflow-x-auto">
  <table id="tides" class="table table-zebra">
    <caption class="sr-only">Tides today</caption>
    <thead><tr><th scope="col">Time</th><th scope="col">Height</th></tr></thead>
    <tbody>
      <tr class="hover:bg-base-300"><td>04:10</td><td>1.2 m</td></tr>
    </tbody>
  </table>
</div>
<ul class="list rounded-box bg-base-100">
  <li class="list-row"><span>Berth 2</span></li>
</ul>
<div class="tooltip" data-tip="Chart datum"><button class="btn btn-sm">CD</button></div>
<nav class="dock dock-sm lg:hidden" aria-label="Quick links">
  <a class="dock-active" href="#berths" aria-current="true"><span class="dock-label">Berths</span></a>
</nav>
```

- `tabs` with `tabs-border` (also `tabs-lift`, `tabs-box`); `tab` and `tab-active` for each tab. The classes do not switch panels: that is the page's script or its links.
- `table` with `table-zebra`. Wrap a wide table in an element that scrolls sideways.
- `tooltip` shows the text of `data-tip` while the element is hovered or holds an element with visible keyboard focus (the built rule's selectors are `:hover` and `:has(:focus-visible)`). Text that exists only in a tooltip is easy to miss; do not put anything essential there.
- `dock` is a bar fixed to the foot of the screen, with `dock-active` for the current item and `dock-label` for its text.

## Names that changed from daisyUI 4

From the upgrade guide at the tag `v5.8.3` (*read*). Each old name in the first column was put in a page and built with 5.8.3, and none has a rule of its own; each replacement produced a rule. One old name is still read: the menu's selectors still test for `.disabled` on an item, inside `:not()`.

| daisyUI 4 | daisyUI 5 |
|---|---|
| `input-bordered`, `select-bordered`, `file-input-bordered` | Nothing: fields have a border. `input-ghost`, `select-ghost`, `file-input-ghost` and `textarea-ghost` remove it |
| `form-control`, `label-text`, `label-text-alt` | `fieldset`, `fieldset-legend`, `label` |
| `btm-nav`, `btm-nav-active` | `dock`, `dock-active` |
| `card-bordered`, `card-compact` | `card-border`, `card-sm` |
| `tabs-bordered`, `tabs-lifted`, `tabs-boxed` | `tabs-border`, `tabs-lift`, `tabs-box` |
| `btn-group`, `input-group` | `join` with `join-item` |
| `active`, `disabled`, `focus` on a menu item | `menu-active`, `menu-disabled`, `menu-focus` |
| `hover` on a table row | A Tailwind utility such as `hover:bg-base-300` |

The guide lists more (avatar, footer, mask, mockup, stat). Read it at <https://daisyui.com/docs/upgrade/> before moving a project from 4 to 5; this table is a reminder, not the migration.
