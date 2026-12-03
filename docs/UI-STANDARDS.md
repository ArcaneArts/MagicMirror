# UI standards and reusable component catalog

The desktop app (`apps/desktop/src/`) is a compact menu bar window (default 480x680). Every new screen, modal, or control must reuse the components below so spacing, borders, keyboard behavior, and dark-theme tokens stay uniform.

## Reusable components (`@/components/common`)

Import all compositions from the barrel export `import { ... } from "@/components/common";`.

| Component | Purpose | Key props |
| --- | --- | --- |
| `SectionCard` | Standard titled card block with optional icon and right-aligned header actions/badges | `title`, `icon?`, `actions?`, `contentClassName?`, `children?` |
| `ModalDialog` | Centered modal overlay with backdrop blur, Escape-key close, close button, optional mono subtitle, and footer slot | `open`, `title`, `icon?`, `subtitle?`, `titleClassName?`, `disableClose?`, `onClose`, `footer?`, `children` |
| `NoticeBanner` | Inline status alert (`success`, `error`, `warning`, `info`) with optional icon and dismiss link | `tone`, `message`, `icon?`, `onDismiss?`, `className?` |
| `FormField` | Labeled form control wrapper with consistent vertical spacing | `id?`, `label`, `className?`, `children` |
| `FolderPickerInput` | Folder path text input paired with native macOS browse button (`pickFolder`) and automatic basename callback | `id?`, `value`, `onChange`, `onPickBasename?`, `placeholder?`, `mono?` |
| `SettingToggleRow` | Single-line preference label aligned with a `Switch` | `label`, `checked`, `onCheckedChange`, `className?` |
| `StatTile` | Compact KPI metric card with icon and tabular numeric value | `label`, `value`, `icon` |
| `ListRow` | Bordered item row for devices, peers, members, or activity entries | `title`, `subtitle?`, `badges?`, `actions?`, `monoSubtitle?`, `className?` |
| `EmptyState` | Muted empty-list message with optional icon and centered card layout | `message`, `icon?`, `centered?`, `className?` |
| `CopyActionButton` | Async clipboard button that swaps its icon to a green checkmark for 2 seconds after copying | `label`, `icon?`, `onCopy`, plus `ButtonProps` |

## Base primitives (`@/components/ui/*`)

Use these low-level controls directly when building forms or new common components:

- `Button` (`variant`: `default | secondary | outline | ghost | destructive`, `size`: `default | sm | icon`)
- `Input`
- `Select` (`compact?: boolean` for dense card-header pickers)
- `Badge` (`variant`: `default | secondary | outline | destructive | success | warning`)
- `Card`, `CardHeader`, `CardTitle`, `CardDescription`, `CardContent`
- `Switch`, `Label`, `Progress`, `Separator`, `Tabs`

## Usage examples

### Adding a new settings section

```tsx
<SectionCard title="Network" icon={<Sliders className="h-3.5 w-3.5 text-primary" />} contentClassName="space-y-2.5">
  <SettingToggleRow
    label="Allow LAN connections"
    checked={draft.allowLan}
    onCheckedChange={(checked) => setDraft({ ...draft, allowLan: checked })}
  />
  <FormField id="coord-port" label="Port">
    <Input id="coord-port" type="number" value={draft.coordinatorPort} onChange={...} />
  </FormField>
</SectionCard>
```

### Adding a new modal

```tsx
<ModalDialog
  open={open}
  title="Revoke Invite"
  subtitle={invite.code}
  disableClose={busy}
  onClose={onClose}
  footer={
    <>
      <Button variant="ghost" size="sm" onClick={onClose} disabled={busy}>Cancel</Button>
      <Button variant="destructive" size="sm" onClick={handleRevoke} disabled={busy}>Revoke</Button>
    </>
  }
>
  {error && <NoticeBanner tone="error" message={error} className="mb-2.5" />}
  <p className="text-xs text-muted-foreground">Devices that already joined keep their current access.</p>
</ModalDialog>
```

## Rules for future contributors and agents

1. **No raw HTML `<select>` styling.** Always use `<Select>` from `@/components/ui/select`.
2. **No custom modal backdrops.** Always wrap dialogs in `<ModalDialog>`.
3. **No custom alert boxes.** Always use `<NoticeBanner tone="...">`.
4. **No duplicate folder pickers.** Always use `<FolderPickerInput>`.
5. **No direct Tauri `invoke` calls in components.** Add a typed function to `src/lib/tauri.ts` (with a browser-preview fallback) and import it from there.
6. **Keep copy short.** Prefer a 1-3 word label (`Mirrors`, `Settle delay (s)`, `Enable`) over paragraphs. Omit marketing subtext and internal stack descriptions.
7. **Extract on the second use.** When a new UI block is needed in two places, move it into `src/components/common/`, re-export it from `index.ts`, and add a row to the table above.
