# Player guide

[Back to README](../README.md)

## Controls

- **Settings** opens in a separate window. You can try controls while adjusting them. Recording a binding temporarily pauses game input.
- **Presets** in Settings → Controls save both layouts, camera sensitivity and vertical inversion. Enter a name under **Save as** and click **Save**. Choose a preset and click **Load** to apply it. Editing a loaded layout leaves the preset unchanged until you choose **Overwrite**. Each preset has its own JSON file under `pmre_data/control_presets`. Existing presets migrate on startup. Click **↻** to refresh the list after copying files.
- **Modern movement** uses camera-relative steering on land and in water. While holding an object, push the stick forward to push or pull it back to pull.
- **Roll** with a direction to dodge left, right, forward or back. Backward input turns the character around for a forward roll toward the camera. Without a direction, Roll moves forward along the character's current heading.
- **Vines** use the horizontal axis of the left stick or the left and right movement keys while hanging. Orbit with the right stick without changing your grip. Press Interact to drop or release and press Jump again to leap off. If the path is blocked, Jump drops you instead.
- **Running** defaults to left stick tilt. Set the threshold in Settings → Controls → Controller (75% by default). Ease off by eight percentage points to walk again. To use a button instead, select Toggle or Hold and assign the Run action. The mode and threshold are saved in each preset.
- **Mounted guns** use the left stick for aiming and the right stick for looking around independently in modern mode.
- **Scripted camera shots** let you look around with the right stick while the game controls the character. The normal follow view resumes when control returns. Pre-rendered movies are unchanged.
- **Conversations** keep the current camera angle and distance in modern mode. Use the right stick to look around. The chosen angle carries over when the conversation ends.
- **Menus and dialogue** have separate Confirm and Back rows in Settings → Controls → Controller. Each accepts two bindings. By default, dialogue accepts A/× or B/○ to confirm. B/○ goes back in menus. Release and press again after a screen change to avoid carrying a press into the next screen.
- **Controller recording** lets you click the binding beside an action, hold one or more buttons together and release to save. Use **+** for another binding, right-click to clear one or press Esc to cancel. Each action supports multiple individual buttons and one chord. The D-pad is bindable during play. Binding a D-pad direction or shoulder button to Confirm or Back takes priority over navigation in that context.
- **Settings → Controls** overrides gameplay bindings by default. Switch it off to use the game's own keyboard and controller settings. On the Keyboard tab, click a binding and press the replacement key. Assigning a key already in use swaps the two bindings. On the Controller tab, press a button to highlight its row, remap buttons including R3, adjust camera sensitivity or invert vertical look. The left stick moves relative to the camera, the right stick orbits and tilts up to 60° above the horizon, and R3 or Q toggles target lock. An amber circle and cross mark the locked target on screen. Flick the right stick left or right to switch to the next target on that side within 15 units. Holding the stick switches only once. Pull back to retreat while attacking. When the target falls or moves out of range, lock mode searches for the nearest available target within 15 units. Press the binding again to stop searching.
- **DualShock 4** supports PS and touchpad click when Windows exposes these buttons. A virtual Xbox 360 controller cannot report touchpad clicks.

## Display and audio

- **Status bar** — Press Ctrl+Alt to release the mouse. Click a control at the bottom to
  adjust volume, mute, switch between 30 and 60 fps, or change texture scaling.
  The cheat menu also submits built-in game codes during play. Their original limits apply.
- **Zoom** on the bottom status bar changes the field of view without moving the camera. Slide left for a wider view (60% minimum) or right for a closer view (160% maximum). Click 100% to restore the original view.
- **Draw distance** in Settings → Display extends terrain visibility and moves distance fog farther away with modern controls. The default is 200%. Choose 100% for the original range or increase it up to 400%. Each area keeps its own base distance, with a maximum radius of 64 units. Longer distances can lower frame rate.
- **Internal resolution** — Choose 1×–12×. At 640 × 480, 12× renders at 7680 × 5760.
  If GPU limits require a lower scale, the bar shows the actual scale first and the requested scale second.
- **Texture scaling** — Under Settings → Display, choose Scale2x for pixel art or
  Lanczos3 (2×–12×) via [pic-scale](https://github.com/awxkee/pic-scale) for smoother
  textures. These filters enlarge textures
  up to 512 × 512 on upload. Internal resolution and window scaling are separate.
- **Text** controls the size and font of game text. High-resolution subtitles and dialogue choices use the selected Windows font at display resolution, with the selected answer in gold. A preview shows the font in Settings. The Japanese UI font supplies missing glyphs. Remote play uses the original text renderer so the video stream includes dialogue.

Start with Lanczos3 at 2×. A 512 × 512 RGBA texture uses 144 MiB at 12× because
texture memory grows with the square of the factor. Filtering runs when a texture changes,
and subsequent draws reuse the uploaded result.

## Cheats

Toggle God mode or Infinite jump in Settings, or press Backspace in play,
enter `god` or `infjump`, and press Enter. God mode restores HP to 100 and protects
against damage and fatal falls. Scripted mission failures still apply.
With Infinite jump, press jump again in midair to gain height. Use left or right
alone to strafe, or hold forward or backward to steer normally. Both cheats
prevent hard landings.
Use ↑ and ↓ in the input box to recall the last 16 entries or return to your draft.

Use `noclip` or select **Noclip** to enable Infinite jump and pass through walls
on foot or in midair. Watch for missing floors. Turn off Noclip to keep jumping
with normal collisions, or disable Infinite jump to turn both off.
The switches are restored at startup. Command history lasts for the current session.

Use `giveall` to refill the current character's weapons, ammunition and all 34 inventory items.
`allweapons` and `allitems` refill them separately. All three commands are repeatable
and leave the original cheat allowance intact. Lightsabers are restricted to Jedi.
Ammunition refills to 9,999. Press Esc and use Page Up / Page Down (LB / RB with modern controls)
to browse the item and weapon pages. Quest items can change
story progression, so consider using a separate save slot.

## Remote play

Remote play lets a guest control the game from another PC over an encrypted connection.
Share the session key only with someone you trust.

## Translation

For a custom interface language, put a translated copy of [en.json](../crates/pmre_loader32/locales/en.json)
in `locales` beside the executable. Keep the nested keys and translate only the values.

To change game dialogue, export the game's text and edit `translation.json`.
The game loads your changes on the next start.
