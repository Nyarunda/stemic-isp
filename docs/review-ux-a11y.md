# UX and accessibility review (Vue pages)

Status: review only. No Vue files were changed.
Source: `frontend/src/` on main at the branch point.

## Keyboard

**Good**
- Account menu handles Escape, arrows, Home, End, and Tab (`AppShell.vue`).
- Focus-visible rings on buttons and inputs (`tokens.css`).
- Dialog forms and permission boxes are real controls, not divs.

**Gaps**
- Sidebar links are in the tab order with no skip link. A keyboard user tabs through every visible item before the page.
- Collapsed sidebar: now merged (#184). Link text stays in the page for screen readers (hidden visually only) and the two-letter marks are `aria-hidden`; the toggle has a fixed label with `aria-expanded`. Still worth a manual check with a screen reader.
- No visible focus style was confirmed on the sidebar `RouterLink` beyond the browser default.
- Modals: confirm focus is trapped and returned. Not verified in every dialog.

## Small screens

**Good**
- `.form-grid` and `.dialog-form` collapse to one column at 600px (`tokens.css`).
- Dashboard split stacks at 800px.
- Header login label hides at 600px.

**Gaps**
- At ≤800px the sidebar becomes a full-width stack. It pushes the page down and has no drawer. Long labels ("Plans and services") make it tall.
- Tables scroll horizontally (`.table-wrap`) with no sticky first column, so the customer name disappears.
- Account button ellipsis at 190–220px can hide the role.
- Touch targets: many buttons are 32px or 26px (`.btn-sm`). 44px is the usual minimum.

## Errors and confirmations

**Good**
- Toasts use a fixed catalogue (`ui.ts`). Server bodies are not shown. That avoids leaking internals.
- Login maps bad origin, rate limit, and unreachable to plain sentences.
- Unavailable page (`App.vue`) is clear and has a retry.

**Gaps**
- Catalogue messages are generic ("The action could not be completed. Check the form and try again."). Staff cannot tell float-too-low from a conflict without reading the form error.
- Confirm destructive actions (void, suspend, disconnect) in the component that opens them. Not every one was opened in this review; check void and customer suspend for an explicit confirm.
- Success toasts disappear in 4.5s. A slow reader on a phone may miss "Changes saved."

## Wording

- Mix of "two-step sign-in" and "MFA" in code; the UI says two-step, which is better.
- "Go-live checklist" and "Online now" are clear.
- Money should always say KES and use grouping. Dashboard uses `formatKes`; confirm every money column does.

## Not a visual redesign

Studio Admin alignment (icons, inset content, Geist actually loaded) is a separate piece of work. This review is keyboard, small screens, and words only.
