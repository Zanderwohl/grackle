# Player loadouts

Every player of a class spawns with the same weapons and hat, taken from the
pack's `loadouts.toml`. This plan lets a player choose. For each profile and
each class there are five weapon loadouts and five cosmetic loadouts. Each has
a name, and one of each kind is in use. A checklist at the end says what is
built.

In this document a class loadout is the pack's entry in `loadouts.toml`, and a
player loadout is a player's choice within it.

## Files

Each class has one file. Each profile has one folder in the user pack, beside
`player.toml`:

```
assets/user/player_loadouts/mercenary.toml      # the usual player
assets/user/player_loadouts-2/mercenary.toml    # --profile 2
```

The folder is not called `loadouts/` because a pack may already contain a
`loadouts.toml` of class loadouts. The file stem is `Class::key`.

```toml
# assets/user/player_loadouts/mercenary.toml
weapons_in_use = 2      # 1–5
cosmetics_in_use = 1    # 1–5

[weapons.1]
name = "Close range"
primary = "shotgun"
secondary = "pistol"

[weapons.2]
name = "Rockets"
primary = "shotgun"
secondary = "rocket_launcher"
melee = "stop_sign"
special = ""       # carried empty

[cosmetics.1]
name = "Formal"
hat = "top_hat"

[cosmetics.3]
hat = ""           # bare head
```

## File rules

- The number in use is its own key, because `weapons` is the table of loadouts and
  cannot also be a number. A key equal to 1 is not written.
- Loadouts are numbered tables. `toml_merge` matches `[[arrays of tables]]` by
  `name`, and a loadout's name may be blank or repeated.
- A loadout with no table uses the class's defaults. The screen shows it as
  "Loadout 3", from the lang file, and that text is not written to the file.
- A class with no file has five default loadouts of each kind, with 1 in use.
  A number outside 1–5 is read as 1.
- A slot key that is absent means the class's `default`. A key with a value
  means that weapon or prop. `""` means the slot is empty.
- The weapon slot keys are the six `Slot` keys that `loadouts.toml` uses. A
  cosmetic loadout has one slot, `hat`.
- A name is at most 24 characters. It is cut when typed and when read.
- A choice is skipped when the class does not permit the weapon, or when no
  pack has the weapon or hat. A skipped slot is empty. The log gets one warning
  when the file is read. The key stays in the file and applies again if a pack
  later supplies it. The weapon editor's rename does not rewrite these files.
- The file is saved in place through `toml_edit`, half a second after the last
  change, by the app binary only. `server.toml` is saved the same way.
- A class file that will not parse is skipped at startup, with a warning giving
  its path, and the class uses the defaults. The first save for that class
  renames the file to `{class}.unreadable-{date}-{time}.toml` and writes a new
  one.
- A cosmetic value is a prop's file stem. When items exist, it becomes a
  reference to an item the player owns.

## Hats offered

The screen offers every prop of the `hat` archetype in this machine's packs,
for every class. A class's `hat` in `loadouts.toml` is unchanged and is the
default. No shipped class has one, so a default loadout is a bare head. The props are listed when the screen opens, by the top-level
`archetype` line of each file, so no prop is parsed.

## Types

`PlayerLoadouts` is a resource, read at startup from the profile's folder by
the plugin that reads `PlayerSettings`. For each class it stores the two
numbers in use and the ten loadouts.

`PlayerLoadouts::in_use(class)` returns a `ChosenLoadout`. That is one `Choice`
per weapon slot and one for the hat. A `Choice` is `Default`, `Empty` or
`Named(key)`.

`Loadout::resolve` turns a `ChosenLoadout` and a class loadout into what a
body gets. `Default` gives the slot's `default`. `Empty` gives nothing. A key
gives that weapon or hat if the slot permits it and the packs have it, and
nothing otherwise. The screen's portrait and the authority both call it.

## From the file to a body

The authority decides what a body carries.

- A client sends `ChosenLoadouts` on `ControlChannel` when it connects
  (`src/game/loadout_choice.rs`). The message has the loadout in use for every
  class the client has a file for, so a class change needs no second message.
  The server stores it on the link as `ClientLoadouts`. It is sent once,
  because the screen is only on the title screen, and the server keeps only a
  link's first. The server reads at most 64 classes, and a key longer than 64
  bytes as an empty slot.
- The player at the authority's own machine is read from the resource.
- `spawn_player` takes an `Outfit` and resolves the player's `ChosenLoadout`
  for the body's class against the server's own tables. A weapon or hat that
  the server lacks, or does not permit the class, is skipped.
- A chosen hat must be a prop of the `hat` archetype in the match's packs.
  `learn_the_hats` reads the prop file once per stem and keeps the answer in
  `HatProps` until the packs change. A refusal is asked again after a prop is
  baked, since a prop saved in the prop editor may now be a hat.
- Where `modes.toml` gives a mode a `loadout`, a body starts with that and the
  player's weapon loadout is not read. The cosmetic loadout still applies.
- A bot takes the class's defaults.
- `ChosenLoadouts` contains no internally tagged enum and no skipped field. It
  gets a postcard round-trip test.

`dress_hats` used to read a class's hat from the catalog on every machine. The
authority now puts a replicated `Cosmetics { hat: Option<String> }` on a
player's body as it is stood up (`replicate_once`), and `dress_hats` reads it.
A body without one, such as a grid body or a portrait, wears its class's hat.
A player's body is not dressed until its `Cosmetics` has arrived. A hat stem
that makes no path inside a pack is worn as nothing.

`loadouts.toml` may not reference a hat that a body wears, so the authority
lists hats in `WornProps`, and the resource manifest includes them. A hat goes
on the list when a client's `ChosenLoadouts` arrives, for every class the mode
allows, so the file is sent before a body wears it. A hat on a body that no
class loadout references is added too. A client that lacks the prop file is
sent it, and mounts the new manifest for that one path. At each pre-game the
list is cut to the hats that connected clients chose for those classes. A corpse wears no hat,
as before.

## Screen

The screen is Bevy UI plates on the egui context camera, like the main menu,
in `src/loadout_screen.rs`. It opens from a Loadouts plate at the bottom left
of the title screen and from nowhere else. While it is up, the main menu's
`Blocker` covers the menu. `Escape` or Back closes it.

```
+------------+--------------+-------------------------------------+
| Mercenary  |              | Weapons                             |
| Scout      |              | [1][2][3][4][5]  [ Rockets        ] |
| Raptor     |   portrait   | Primary    [pic] Shotgun            |
| Soldier    |              | Secondary  [pic] Rocket launcher    |
| Pyro       |              | Melee      [pic] Stop sign          |
| ...        |              | ...                                 |
|            | Mercenary    | Cosmetics                           |
|            | 150 health,  | [1][2][3][4][5]  [ Formal         ] |
|            | 50 armor     | Hat        [pic] Top hat            |
|            |              |                              [Back] |
+------------+--------------+-------------------------------------+
```

| Part | Built from |
| --- | --- |
| Class list | `PlateButton`s in a column of one width. Every class in `Class::known`, in display order. Each stands a fixed gap from the panel's slanted left side, so a lower button is further left (`hug_the_edges`). |
| Back | A `PlateButton` at the bottom right, the same gap from the panel's right side. |
| Portrait | A `PortraitBody` stood as the class picker stands its own, larger. The body wears the cosmetic loadout shown and carries the weapon of the slot row last clicked, else the lowest slot's. |
| Tabs 1–5 | A `PlateRow` of `PlateButton`s in a `bevy_ui_widgets::RadioGroup`, each a `RadioButton`. The tab in use is `Checked` and lighter than the others. |
| Name | The `bevy_ui_widgets` text input on a `Plate`. A blank name shows "Loadout 3" in gray. |
| Slot row | The slot's label, then a `Plate` with the prop's thumbnail (`Thumbnails`) and the weapon's name. |
| Hat picker | A full panel with five columns and three rows per page. It opens on the equipped hat. Previous and Next wrap around. Empty clears the hat, and Back returns without changing it. |
| Weapon picker | A `bevy_ui_widgets::Popover` under the row, with a tile per permitted weapon and a tile for Empty. A tile for what the class gives anyway writes no key, so the slot follows the class's default. The chosen tile is lighter than the others. It opens above the row where there is no room below. |

## Screen rules

- Drag horizontally on the portrait to turn the player. Two portrait widths
  make a full turn. A flick keeps the player turning and slows to a stop.
  Press the portrait again to stop it immediately.
- Clicking a tab shows that loadout and puts it in use.
- `Escape` closes an open picker first, then the screen.
- A tab shows its number. The name is in the field beside the tabs.
- A slot with nothing permitted has no row. The Scout has Secondary and Melee.
- Rows and tiles come from this machine's packs (`default_packs()`).
- The weapon rows edit the file in every mode. The screen does not mention a
  mode that sets its own weapons.
- The screen has no hint text and no empty-state text.
- The panel is scaled to fit the window safe zone, as the class picker's is
  (`fit_the_panel`).
- The digit keys do nothing here.

`bevy_ui_widgets` is in Bevy's default plugins. Its radio group, text input and
popover draw nothing, so the plates do the drawing. The text input uses
`bevy_input_focus`. `resolve_actions` fires no action on a key while a
`TextInput` has the keyboard, as it does for egui's text fields. The confirm or
cancel key in a name field gives the keyboard back. The nodes are spawned once, when
the screen opens or the classes change. After that `show_or_hide` writes what
changed onto them: a button's swatch, a line of text, a picture, a name field's
text. Respawning them hid every plate for the frame its panel takes to be laid
out, which showed as a flicker on each press. A slot the class has no row for
is spawned and left out of layout. The weapon picker is spawned and despawned under its row. Opening, paging through or leaving the hat gallery replaces the panel. Only pictures on the current screen request thumbnails.
The tabs are not reached by the arrow keys.

The screen was checked from screenshots of the running game at 1280×720, after a change of class.
Clicks and typing a name were not tried in the running game.

## Not planned

A hat per team, and copying a loadout to another number or class.

## Checklist

Stage 1, files:

- [x] `PlayerLoadouts`, `ClassLoadouts`, `ChosenLoadout`, `Choice` and the class file's serde in `src/common/player_loadouts.rs`
- [x] Read `player_loadouts{-N}/*.toml` at startup (`PlayerSettingsPlugin`); skip a file that will not parse, with a warning giving its path
- [x] `PlayerLoadoutsFilePlugin`: save in place with `toml_merge`, half a second after the last change; `saving_an_untouched_file_changes_no_bytes`, `one_edit_changes_one_line`, `a_default_loadout_writes_no_table`
- [x] `Loadout::resolve`; `a_choice_the_class_does_not_permit_is_skipped`, `an_empty_slot_stays_empty`
- [x] One warning per skipped weapon once the class loadouts are known (`warn_about_skipped_choices`)
- [x] The same warning for a hat no pack has, when the screen opens and lists the hat props

Stage 2, hats on bodies:

- [x] Replicated `Cosmetics` on a player's body; `dress_hats` reads it; `a_body_wears_what_its_cosmetics_say_and_not_its_classes_hat`
- [x] `WornProps` in the resource manifest; `a_worn_prop_is_a_root_and_a_stem_that_leaves_the_pack_is_not`

Stage 3, the match:

- [x] Fill `WornProps` from each link's `ChosenLoadouts` as it arrives, and rebuild it from the connected links at each pre-game, so a hat is sent before its body stands and a hat nobody wears is dropped
- [x] `ChosenLoadouts` on `ControlChannel`, sent on connect, stored on the link; a postcard round-trip test
- [x] `spawn_player` resolves it against the server's tables; a mode's `loadout` replaces the weapon loadout
- [x] `a_client_spawns_with_the_loadout_it_chose`, `a_weapon_the_server_lacks_is_skipped`, `a_hat_the_server_lacks_is_skipped`, `a_bot_takes_the_defaults`

Stage 4, the screen:

- [x] Add the `bevy_ui_widgets` plugins; no action fires while its text input has the keyboard
- [x] `loadout_screen.rs`: the class list, the portrait, Back, the `Blocker`, `Escape`
- [x] Tabs as a radio group in a `PlateRow`; the name field
- [x] Slot rows with thumbnails; the popover picker with Empty; hats listed from every pack's `hat` props
- [x] The portrait wears and carries what is shown
- [x] A Loadouts plate at the bottom left of the title screen
- [x] `loadouts.*` lang keys, including the default loadout names
- [x] Tests: a tab click changes the number in use; a slot with nothing permitted has no row; the panel fits the window safe zone

Stage 5:

- [x] CLAUDE.md section
