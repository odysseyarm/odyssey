# Writing

How Odyssey words things: Desktop app strings, the website and help pages,
install guides, SDK guides and API docs, and developer docs. The
[style guide](./README.md) covers how things look; this page covers what they
say.

Where a well-known product already has a sentence for the same moment, use that
sentence and swap only the nouns. People have read "Do not unplug" and "Make
sure it's turned on" many times, so they act on them without stopping. Every
rule and sentence below comes from the linked pages, read in December 2026.
The [Sources](#sources) list has every page.

## Everywhere

- Use short, plain words: "use", not "utilize"; "to", not "in order to".
  ([Microsoft](https://learn.microsoft.com/en-us/style-guide/word-choice/use-simple-words-concise-sentences))
- No exclamation marks, buzzwords, "please", "simply" or "easy".
  ([Google](https://developers.google.com/style/tone), [Apple](https://developer.apple.com/design/human-interface-guidelines/writing))
- No hype ("revolutionary", "next-generation", "seamless"). Give a number or a
  task instead.
  ([Microsoft](https://learn.microsoft.com/en-us/style-guide/word-choice/use-simple-words-concise-sentences), [Material](https://m1.material.io/style/writing.html))
- Don't write "we" in the app. "We're having trouble" doesn't say who or what.
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/writing))
- Use one term for one thing, the way Apple always says "Forget" and Windows
  always says "Remove device". Odyssey uses tracker, dongle, marker board,
  screen, zero, and "Forget" for removing a pairing.
  ([Apple](https://support.apple.com/en-om/guide/mac-help/blth1004/mac), [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows))
- Say "turn on", "turned on" and "turn off", never "switch on". Apple,
  Microsoft, Xbox, Meta and PlayStation all do.
  ([Apple](https://support.apple.com/119917), [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/fix-bluetooth-problems-in-windows), [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc))
- No em or en dashes. Use a period, comma, colon, parentheses, or "to" for a
  range. (Odyssey rule)
- Describe interfaces factually. Don't claim expertise in a field or protocol.
  (Odyssey rule)

## Rules by surface

### App UI

Buttons

- A button names its result in one or two words: "Save zero", "Forget
  pairing", "Install update".
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/alerts))
- The button that cancels is always "Cancel". In a confirmation, the other
  button names the action, never "OK".
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/alerts), [Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-confirm))
- Dismiss an error with "Close", not "OK". Problems aren't OK.
  ([Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-warn))
- In a wizard, "Next" only moves on. The step that commits something names the
  action ("Save calibration"). Odyssey ends flows with "Done", as Apple does.
  ([Microsoft](https://learn.microsoft.com/en-ie/Windows/Win32/uxguide/win-wizards), [Apple](https://developer.apple.com/design/human-interface-guidelines/writing))
- To send someone to a setting, give a button that opens it, not a path to
  follow.
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/writing))

Titles and status

- Never title an alert "Error" or an error number alone.
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/alerts))
- Running status starts with a verb and ends with one ellipsis character:
  "Installing firmware…". Finished status says what finished, with no "has
  been": "Zero saved".
  ([Microsoft](https://learn.microsoft.com/en-us/windows-server/manage/windows-admin-center/extend/guides/ui-text-style-guide), [Material](https://m1.material.io/style/writing.html))
- Connection status is short and sentence case: "Connected", "Not connected",
  "Connecting…". Use "Disconnected" for the moment it happens ("Tracker
  disconnected."), not as the steady state.
  ([Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/fix-bluetooth-problems-in-windows))

Errors

- An error says what happened, then one thing to do: "Couldn't [action].
  [One step], then try again."
  ([Microsoft](https://learn.microsoft.com/en-us/windows-server/manage/windows-admin-center/extend/guides/ui-text-style-guide), [Microsoft dialogs](https://learn.microsoft.com/en-us/windows/apps/design/controls/dialogs-and-flyouts/dialogs))
- One message per cause. If the app knows the cause, say that one, not a list
  of guesses. If it truly doesn't know, say "An unknown error occurred."
  ([Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-error))
- Put error codes below the text or under Details, as "Error code: …", not
  inside the sentence.
  ([Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-error))
- Suggest contacting support only when it is the likely fix.
  ([Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-error))
- No blame and no interjections ("Oops"). Give the fix, not the rule that was
  broken.
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/writing), [Material](https://m1.material.io/patterns/errors.html))

Confirmations

- Ask only before an action that is uncommon or can't be undone. Don't confirm
  leaving an unfinished task.
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/alerts), [Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-confirm))
- The title is a short question and the buttons answer it: "Forget this
  pairing?" with "Forget pairing" and "Cancel". The body says what happens
  next.
  ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/design/controls/dialogs-and-flyouts/dialogs), [Apple](https://support.apple.com/en-om/guide/mac-help/blth1004/mac))
- Add "permanently" to the title only when the action can't be undone.
  ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/design/controls/dialogs-and-flyouts/dialogs))

Settings

- A toggle label is one or two words, usually nouns. Use a checkbox when a
  Save step follows.
  ([Microsoft](https://learn.microsoft.com/en-us/windows/apps/design/controls/toggles))
- A setting's description says what happens when it is on.
  ([Apple](https://developer.apple.com/design/human-interface-guidelines/writing))
- Write the default as "Turned off by default."
  ([Docker](https://docs.docker.com/desktop/settings-and-maintenance/settings/))
- Say what a change does in the active voice: "Changing this restarts the
  tracker." not "The change will be applied when …".
  ([Microsoft](https://learn.microsoft.com/en-ie/windows/apps/design/style/writing-style))

### Pairing

- Pair one thing with another, and name both: "Pair with this computer", "Pair a
  tracker with a dongle". Not "Pair this computer" or "Pair to".
- An offer that Odyssey makes by itself says what it is good for, and is turned
  down with "Not now" instead of "Cancel", because nobody started anything.
- Call a device by its name. Show a serial number or address only in its
  details, or its last four characters when two devices have the same name.
- Pairing-mode steps take one shape: "Press and hold the [button] for [N]
  seconds, until the [light] blinks." Name the button and what the person will
  see. Only write the light and the time once the firmware confirms them.
  ([Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc), [PlayStation](https://www.playstation.com/en-us/support/hardware/pair-dualsense-controller-bluetooth/), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22416), [Logitech](https://support.logi.com/hc/en-150/articles/39880667783063-How-do-I-pair-my-mouse-or-keyboard-to-a-new-Logi-Bolt-receiver))
- Lights mean the same thing everywhere: blinking is pairing or searching,
  steady is connected.
  ([Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22416))
- For distance, say "within range of" the dongle or this computer, and use
  that phrase everywhere instead of "nearby" or "near".
  ([Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows))
- Troubleshooting goes in this order: turned on and charged, turn off and on,
  cable or port, restart the computer, forget and pair again.
  ([Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/wireless-controller-solution), [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows))
- A forget confirmation says what the person will have to do afterwards.
  ([Apple](https://support.apple.com/en-om/guide/mac-help/blth1004/mac), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/47764/))
- State limits as a number: "up to eight wireless controllers".
  ([Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22416))
- Help page titles state the problem in the reader's words: "If you can't pair
  …", "won't connect".
  ([Apple](https://support.apple.com/en-us/108788), [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/wireless-controller-solution))

### Firmware updates

- Make "update the app first" step 1 when the device needs a newer app.
  ([Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/26321), [Elgato](https://help.elgato.com/hc/en-us/articles/26575074499853-Elgato-Stream-Deck-Neo-Firmware-Update))
- Put the warning in the step where the risk starts: what not to do, and until
  when. Name the app and the computer as well as the device.
  ([Elgato](https://help.elgato.com/hc/en-us/articles/26575074499853-Elgato-Stream-Deck-Neo-Firmware-Update), [Apple](https://support.apple.com/en-my/118251), [HTC VIVE](https://www.vive.com/au/support/vive-pro2/category_howto/updating-the-controller-firmware.html), [Garmin](https://www8.garmin.com/manuals/webhelp/edge520/EN-US/GUID-B53296DF-CC85-48A0-B348-EF495665DD46.html))
- A short positive form, "Leave it plugged in.", is fine for a status line.
  ([Apple](https://support.apple.com/en-us/HT210614))
- Say how long it takes in plain numbers, only when Odyssey knows the number.
  ([Logitech](https://support.logi.com/hc/articles/31423137031191-Mouse-or-keyboard-stopped-working-during-firmware-update-and-blinks-red-and-green), [Apple](https://support.apple.com/en-my/118251))
- Say what the device does during the update (stops responding, restarts).
  ([Elgato](https://help.elgato.com/hc/en-us/articles/4412175612429-Stream-Deck-Update-Device-Firmware))
- A retry is one concrete step plus "try again".
  ([Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/26321), [Apple](https://support.apple.com/en-us/106340))
- Describe update or recovery mode by what the person sees, then say that it
  needs to be updated.
  ([Apple](https://support.apple.com/en-my/118251), [Logitech](https://support.logi.com/hc/en-ca/articles/360050317534-Unpaired-device-stuck-in-bootloader-mode))

### Calibration and zeroing

- Say where the camera or tracker goes, what to aim at, how long to hold
  still, and how to tell it worked.
  ([ShootOFF](https://github.com/phrack/ShootOFF/wiki/Using-the-Projector-Arena/12510611b47c6c7aff73f2f8a38ef59a3400fbb7), [Tobii](https://help.tobii.com/hc/en-us/articles/213676709-Get-started-with-your-Eye-Tracker))
- For a motion sensor, say where to put the device and how long to wait, not
  "don't move".
  ([Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22340/~/how-to-calibrate-the-controllers), [MantisX](https://mantisx.com/pages/mantisx-instructions))
- Name sunlight. Five products do, for cameras and IR sensors alike.
  ([Nintendo](https://nintendo.co.uk/Support/Wii/Troubleshooting/Wii-Remote-Controllers-amp-Sensor-Bar/Cursor-is-off-centre-jerky-erratic-disappears-etc-/Cursor-is-off-centre-jerky-erratic-disappears-etc--244285.html), [Meta](https://www.meta.com/help/quest/889793039325956/), [PlayStation](https://www.playstation.com/en-us/support/hardware/ps-vr2-set-up/), [Microsoft Kinect](https://learn.microsoft.com/en-us/previous-versions/windows/kinect-1.8/hh855356(v=ieb.10)), [MantisX](https://mantisx.com/pages/laser-academy-initial-setup))
- Environment fixes read "Make sure your area is free of [thing] such as
  [examples]", with concrete examples.
  ([Meta](https://www.meta.com/help/quest/889793039325956/))
- Give player distance as a range in both units, measured from the screen:
  "between 3 and 10 feet (1 to 3 metres) directly in front of the TV". Only
  publish a range Odyssey has measured.
  ([Nintendo](https://nintendo.co.uk/Support/Wii/Troubleshooting/Wii-Remote-Controllers-amp-Sensor-Bar/Cursor-not-appearing/Cursor-not-appearing-244279.html))
- Tell people to calibrate in the light they will train in.
  ([Microsoft](https://support.microsoft.com/en-gb/windows/hardware/display-graphics/calibrate-your-hdr-display-using-the-windows-hdr-calibration-app), [Tobii](https://help.tobii.com/hc/en-us/articles/115003827934))
- Zeroing writes "point of aim" and "point of impact" in full, aims at "the
  center" of the target, and ends with a separate confirm step.
  ([SIG Sauer](https://www.sigsauer.com/blog/how-to-zero-a-red-dot-sight-on-a-pistol), [Vortex](https://vortexoptics.com/blog/how-to-sight-in-your-hunting-rifle-in-three-shots-or-less.html))
- Tell people to keep the training weapon's sights set like their real
  weapon's, and to zero in Odyssey rather than move the sights.
  ([SIRT](https://shop.actiontarget.com/images/NLT%20SIRT%20110%20Pro%20Training%20Manual.pdf))

For [guided holds](README.md#instructional-graphics), give one instruction
at a time. “Hold steady until the ring fills” tells the player when to move.
If the tracker loses sight of the markers, say “Keep all six markers in view”.
Do not ask the player to fire or press a key for each target.

Call the last three of the 15 screen aims **checks**. For the sight offset,
only the last of the five aims is a check. Report the error in millimeters
before asking the player to save. Keep quick zero separate: it adjusts the
point of aim without changing the saved sight offset.

### Help pages and install guides

- Open with one sentence of context, then numbered steps, one action each. Put
  the goal first: "To start a new document, click …".
  ([Google](https://developers.google.com/style/procedures))
- On-screen controls take "select", "open", "enter", "turn on". Physical
  buttons take "press" and "press and hold … until".
  ([Microsoft](https://learn.microsoft.com/en-gb/style-guide/procedures-instructions/describing-interactions-with-ui), [Apple](https://support.apple.com/118576))
- State prerequisites before step 1, as a list.
  ([Microsoft Learn](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/main/articles/storage/blobs/storage-quickstart-blobs-python.md))
- One heading per platform. Introduce each command with a sentence that ends in
  a colon.
  ([Tailscale](https://tailscale.com/docs/install/linux), [Stripe](https://docs.stripe.com/get-started/development-environment?lang=python))
- Say which step needs the internet, admin rights or a restart, at that step.
  ([Visual Studio](https://learn.microsoft.com/en-us/visualstudio/ide/create-an-offline-installation-of-visual-studio))
- Linux USB access: say why the udev rule is needed, how to install it, then
  "disconnect and reconnect the device". Group changes need a log out and log
  back in.
  ([Trezor](https://trezor.io/guides/trezorctl/udev-rules), [Docker](https://docs.docker.com/engine/install/linux-postinstall/))
- End with a check that names where to look.
  ([Tailscale](https://tailscale.com/docs/install/linux), [Apple TV](https://support.apple.com/102451))

### SDK guides and API docs

- Doc comment summaries are third person present: "Returns", "Creates",
  "Gets". Python docstrings generated from Rust keep the Rust form.
  ([Rust RFC 1574](https://rust-lang.github.io/rfcs/1574-more-api-documentation-conventions.html), [.NET](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Method.md))
- Keep the first paragraph of a Rust doc comment (everything before the first
  blank `///` line) under 200 characters, or Clippy's
  `too_long_first_doc_paragraph` lint fails CI. Write one summary sentence, a
  blank `///` line, then the detail.
  ([Rust RFC 1574](https://rust-lang.github.io/rfcs/1574-more-api-documentation-conventions.html))
- Every public item has a summary line. A `Since:` line or a `# Safety`
  section alone is not one.
  ([Apple DocC](https://raw.githubusercontent.com/swiftlang/swift-docc/main/Sources/docc/DocCDocumentation.docc/writing-symbol-documentation-in-your-source-files.md))
- Types get a noun phrase in Rust. C# classes start "Represents", constructors
  "Initializes a new instance of the X class.", and methods that return a
  `Task` start "Asynchronously".
  ([.NET class](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Class.md), [.NET constructor](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Constructor.md), [.NET method](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Method.md))
- Use the stock Rust sections and openers: `# Errors` with "Returns
  [`Error::X`] if …", `# Panics` with "Panics if …", `# Safety` with one bullet
  per pointer ("`ptr` must be …"), and `# Examples` (plural) using `?`.
  ([Rust API Guidelines](https://rust-lang.github.io/api-guidelines/documentation.html), [Rust std](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/ffi/c_str.rs))
- Optional returns put the value first: "Returns X, or `None` if Y."
  ([Rust std](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/slice/mod.rs), [libusb](https://raw.githubusercontent.com/libusb/libusb/master/libusb/core.c))
- Put the unit beside the value: "4.0 ms". Where a field has no room for it, name it in
  the description: "in milliseconds".
  ([.NET](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Property-Value.md))
- Availability is one line, `Since: Odyssey Desktop 0.7.4.`, on the
  declaration. [Rust API conventions](../development/rust-api.md) says which
  release to name.
  ([Javadoc](https://docs.oracle.com/en/java/javase/21/docs/specs/javadoc/doc-comment-spec.html), [Python](https://raw.githubusercontent.com/python/devguide/main/documentation/markup.rst))
- A deprecation note says when, then "Use X instead."
  ([Rust std](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/str/mod.rs), [Python](https://docs.python.org/3/library/datetime.html), [GitLab](https://gitlab.com/gitlab-org/gitlab/-/raw/master/doc/development/documentation/styleguide/deprecations_and_removals.md))
- A guide step shows the code, then what success looks like, with output
  "similar to the following".
  ([Stripe](https://docs.stripe.com/get-started/development-environment?lang=python), [Embassy](https://raw.githubusercontent.com/embassy-rs/embassy/main/docs/pages/getting_started.adoc))
- Task pages end with "Next steps". Reference pages end with "See also".
  Troubleshooting goes last.
  ([Microsoft Learn](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/main/articles/storage/blobs/storage-quickstart-blobs-python.md), [GitLab](https://gitlab.com/gitlab-org/gitlab/-/raw/master/doc/development/documentation/topic_types/troubleshooting.md))

### Developer docs

- A README says what it is in one sentence, then how to start, where to get
  help, and the license. Use relative links inside the repository.
  ([GitHub](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/about-readmes), [Tokio](https://raw.githubusercontent.com/tokio-rs/tokio/master/README.md))
- Decision records keep the facts value-neutral and state the decision in full
  sentences, active voice. Odyssey's sections (Facts, Decision, Accepted,
  Rejected) map to Nygard's Context, Decision, Consequences. Unlike Nygard,
  Odyssey deletes a replaced decision instead of marking it superseded.
  ([Nygard](https://cognitect.com/blog/2011/11/15/documenting-architecture-decisions), [MADR](https://adr.github.io/madr))
- Changelogs group entries under Added, Changed, Deprecated, Removed, Fixed and
  Security, newest version first. Entries describe the new behavior in the
  present tense ("Home now shows …"). To choose between Fixed and Changed,
  ask whether the old behavior was a bug. Mark breaking entries
  `**Breaking:**`.
  ([Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), [Keep a Changelog 2.0.0](https://keepachangelog.com/en/2.0.0/))
- Release notes open with what the release includes and what it needs, then
  copy the changelog section.
  ([Apple Xcode](https://developer.apple.com/documentation/xcode-release-notes/xcode-16-release-notes), [Keep a Changelog 2.0.0](https://keepachangelog.com/en/2.0.0/))
- Firmware READMEs follow the Zephyr board order: overview, hardware,
  supported features, connections, programming and debugging, flashing,
  references. Recovery steps name the button and the moment: "hold down [button]
  while plugging the board into USB".
  ([Zephyr](https://raw.githubusercontent.com/zephyrproject-rtos/zephyr/main/doc/templates/board.tmpl), [MicroPython](https://micropython.org/download/RPI_PICO/))
- Bug reports ask for current behavior, expected behavior, steps to reproduce,
  and environment.
  ([GitHub](https://raw.githubusercontent.com/github/docs/main/content/communities/using-templates-to-encourage-useful-issues-and-pull-requests/syntax-for-issue-forms.md))

## Standard sentences

Use these as written, swapping only the bracketed words. Each one copies a
sentence that the linked products use for the same moment.

### Pairing and connecting

| Odyssey moment | Sentence we use | Based on |
|---|---|---|
| Device must be on | "Make sure the tracker is turned on." | [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/fix-bluetooth-problems-in-windows), [Meta](https://www.meta.com/help/quest/967070027432609/), [Apple](https://support.apple.com/en-om/guide/mac-help/blth1004/mac) |
| Turn it off and on | "Turn off the tracker, wait a few seconds, then turn it back on." | [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/fix-bluetooth-problems-in-windows), [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/wireless-controller-solution) |
| Pairing failed | "Couldn't pair. Make sure the tracker is turned on and within range of the dongle, then try to pair again." | [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows), [Apple](https://support.apple.com/en-us/108788) |
| Paired but won't connect | "If the tracker appears in the list but won't connect, forget it and pair it again." | [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows) |
| Connection keeps dropping | "If the tracker won't stay connected, move it closer to the dongle. Other wireless devices nearby can cause interference." | [Apple](https://support.apple.com/ht204540), [Microsoft](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows) |
| Replug the dongle | "Unplug the dongle from this computer, then plug it back in." | [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc) |
| Connect by cable | "Connect the tracker to this computer using the USB cable." | [Garmin](https://www8.garmin.com/manuals/webhelp/edge520/EN-US/GUID-B53296DF-CC85-48A0-B348-EF495665DD46.html), [PlayStation](https://www.playstation.com/en-us/support/hardware/dualsense-controller-support/), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/27784/) |
| Cable or port problem | "Try a different USB cable or port. Use a cable that supports data transfer." | [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/wireless-controller-solution), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/27784/) |
| Bluetooth off | "Make sure Bluetooth is turned on." | [Apple](https://support.apple.com/ht204540), [Apple Pencil](https://support.apple.com/en-us/108788) |
| Nothing found nearby | "No new accessories found. Make sure the accessory is turned on and ready to pair." | [Apple](https://support.apple.com/en-om/guide/mac-help/blth1004/mac), [Microsoft](https://support.microsoft.com/en-US/windows/pair-a-bluetooth-device-in-windows-2be7b51f-6ae9-b757-a3b9-95ee40c3e242) |
| Forget confirmation | Title "Forget this pairing?", body "You'll have to pair the tracker again to use it with this computer.", buttons "Forget pairing" and "Cancel" | [Apple](https://support.apple.com/en-om/guide/mac-help/blth1004/mac), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/47764/) |
| Ways to connect | "You can connect the tracker to this computer by using a USB cable, the Odyssey dongle, or Bluetooth." | [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc) |

### Firmware updates

| Odyssey moment | Sentence we use | Based on |
|---|---|---|
| Check button | "Check for updates" | [Windows Update](https://support.microsoft.com/en-us/windows/windows-update-faq-8a903416-6f45-0718-f5c7-375e92dddeb2), [Logitech](https://support.logi.com/hc/en-us/articles/35063371287319-Troubleshoot-the-Background-Device-Firmware-Update) |
| App too old | "Make sure Odyssey has the latest update installed." | [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/26321), [Elgato](https://help.elgato.com/hc/en-us/articles/26575074499853-Elgato-Stream-Deck-Neo-Firmware-Update) |
| During the update | "Do not unplug the dongle or close Odyssey while the firmware update is in progress." | [Elgato](https://help.elgato.com/hc/en-us/articles/26575074499853-Elgato-Stream-Deck-Neo-Firmware-Update), [Apple](https://support.apple.com/en-my/118251), [HTC VIVE](https://www.vive.com/au/support/vive-pro2/category_howto/updating-the-controller-firmware.html), [Garmin](https://www8.garmin.com/manuals/webhelp/edge520/EN-US/GUID-B53296DF-CC85-48A0-B348-EF495665DD46.html) |
| Status line during the update | "Leave it plugged in." | [Apple](https://support.apple.com/en-us/HT210614) |
| Update finished | Title "Update complete", body "You can use the tracker as normal." | [Elgato](https://help.elgato.com/hc/en-us/articles/26575074499853-Elgato-Stream-Deck-Neo-Firmware-Update), [HTC VIVE](https://www.vive.com/au/support/vive-pro2/category_howto/updating-the-controller-firmware.html) |
| Update stopped | "The update stopped before it could be completed. Try again." | [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/26321) (same sentence on three pages) |
| Retry alert | "Couldn't update the tracker. Do you want to try again?" with "Try again" and "Cancel" | [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/27823/p/897/c/898), [Microsoft](https://learn.microsoft.com/en-us/windows-server/manage/windows-admin-center/extend/guides/ui-text-style-guide) |
| Update mode | "The tracker is in update mode and needs to be updated." | [Apple](https://support.apple.com/en-my/118251) |
| Recovery intro | "The tracker didn't finish updating. Try the following:" | [Logitech](https://support.logi.com/hc/en-ca/articles/360050317534-Unpaired-device-stuck-in-bootloader-mode) |
| During recovery | "Keep the tracker connected." | [Apple](https://support.apple.com/118106) |
| USB retry steps | "Unplug the tracker and plug it back in." "Switch to a different USB port on your computer." | [Apple](https://support.apple.com/108308), [Xbox](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc) |

### Errors, confirmations and settings

| Odyssey moment | Sentence we use | Based on |
|---|---|---|
| Any failure | "Couldn't [action]. [One step], then try again." | [Microsoft](https://learn.microsoft.com/en-us/windows-server/manage/windows-admin-center/extend/guides/ui-text-style-guide), [Microsoft dialogs](https://learn.microsoft.com/en-us/windows/apps/design/controls/dialogs-and-flyouts/dialogs) |
| Cause unknown | "An unknown error occurred." | [Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-error) |
| Error detail | "Error code: [code]" below the message | [Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-error), [Microsoft](https://learn.microsoft.com/en-us/windows-server/manage/windows-admin-center/extend/guides/ui-text-style-guide) |
| Dismiss an error | "Close" | [Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-warn) |
| Unsaved changes | "Save changes?" with "Save", "Don't save" and "Cancel" | [Material](https://m1.material.io/style/writing.html), [Microsoft](https://learn.microsoft.com/windows/win32/uxguide/mess-confirm) |
| Default state | "Turned off by default." | [Docker](https://docs.docker.com/desktop/settings-and-maintenance/settings/) |
| Linux permissions | "Afterwards, disconnect and reconnect the device." | [Trezor](https://trezor.io/guides/trezorctl/udev-rules), [Arduino](https://support.arduino.cc/hc/en-us/articles/9005041052444-Fix-udev-rules-on-Linux) |
| Group change | "Log out and log back in so that your group membership is re-evaluated." | [Docker](https://docs.docker.com/engine/install/linux-postinstall/) |
| Step needs a network | "You must have an internet connection to complete this step." | [Visual Studio](https://learn.microsoft.com/en-us/visualstudio/ide/create-an-offline-installation-of-visual-studio) |

### Calibration and zeroing

| Odyssey moment | Sentence we use | Based on |
|---|---|---|
| Point the camera | "Point the camera at the screen." | [ShootOFF](https://github.com/phrack/ShootOFF/wiki/Using-the-Projector-Arena/12510611b47c6c7aff73f2f8a38ef59a3400fbb7) |
| Frame the screen | "Make sure the entire screen is visible and centered in the camera view." | [Laser Ammo](https://www.opticsforyou.com/i/pdf/opplanet-laser-ammo-short-throw-camera-setup-guide-pdf.pdf), [ShootOFF](https://github.com/phrack/ShootOFF/wiki/Using-the-Projector-Arena/12510611b47c6c7aff73f2f8a38ef59a3400fbb7) |
| Measuring | "Keep the camera still. This takes a few seconds." | [MantisX](https://train.mantisx.com/instructions/), [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22340/~/how-to-calibrate-the-controllers) |
| Don't block the screen | "Don't walk in front of the screen during this step." | [Laser Ammo](https://www.opticsforyou.com/i/pdf/opplanet-laser-ammo-short-throw-camera-setup-guide-pdf.pdf) |
| Motion sensor calibration | "Place the tracker on a flat, stable surface and wait for a moment." | [Nintendo](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22340/~/how-to-calibrate-the-controllers), [Nintendo](https://www.nintendo.com/en-gb/Support/Troubleshooting/How-to-Calibrate-Motion-Controls-on-Nintendo-Switch-1549111.html), [MantisX](https://mantisx.com/pages/mantisx-instructions) |
| Redo calibration | "Select Recalibrate, and follow the instructions on the screen to recalibrate." | [Tobii](https://help.tobii.com/hc/en-us/articles/213676709-Get-started-with-your-Eye-Tracker) |
| Calibrate again later | "Calibrate again whenever you change your display setup." | [Microsoft](https://support.microsoft.com/en-gb/windows/hardware/display-graphics/calibrate-your-hdr-display-using-the-windows-hdr-calibration-app) |
| Light sources | "Make sure there are no bright light sources, including sunlight, behind or near the screen." | [Nintendo](https://nintendo.co.uk/Support/Wii/Troubleshooting/Wii-Remote-Controllers-amp-Sensor-Bar/Cursor-is-off-centre-jerky-erratic-disappears-etc-/Cursor-is-off-centre-jerky-erratic-disappears-etc--244285.html), [PlayStation](https://www.playstation.com/en-us/support/hardware/ps-vr2-set-up/), [Meta](https://www.meta.com/help/quest/889793039325956/) |
| Reflections | "Make sure your area is free of reflective surfaces such as mirrors, glass or polished marble." | [Meta](https://www.meta.com/help/quest/889793039325956/), [MantisX](https://mantisx.com/pages/laser-academy-initial-setup), [Microsoft Kinect](https://learn.microsoft.com/en-us/previous-versions/windows/kinect-1.8/hh855356(v=ieb.10)) |
| Line of sight | "Make sure there are no obstructions between the tracker and the markers." | [Meta](https://www.meta.com/help/quest/889793039325956/), [PlayStation](https://playstation.com/en-gb/support/hardware/pc-ps-vr2-troubleshoot) |
| Lens | "Make sure the camera on the tracker is clean." | [Meta](https://www.meta.com/help/quest/889793039325956/), [Nintendo](https://nintendo.co.uk/Support/Wii/Troubleshooting/Wii-Remote-Controllers-amp-Sensor-Bar/Cursor-not-appearing/Cursor-not-appearing-244279.html) |
| What zeroing is | "Zeroing aligns your point of aim with your point of impact." | [SIG Sauer](https://www.sigsauer.com/blog/how-to-zero-a-red-dot-sight-on-a-pistol), [Vortex](https://vortexoptics.com/blog/how-to-sight-in-your-hunting-rifle-in-three-shots-or-less.html) |
| Before zeroing | "Use a stable shooting position." | [SIG Sauer](https://www.sigsauer.com/blog/how-to-zero-a-red-dot-sight-on-a-pistol), [Vortex](https://vortexoptics.com/blog/how-to-sight-in-your-hunting-rifle-in-three-shots-or-less.html) |
| Confirm the zero | "Fire a confirmation shot at the center of the target. If the shot lands on the center, select Save zero." | [Vortex](https://vortexoptics.com/blog/how-to-sight-in-your-hunting-rifle-in-three-shots-or-less.html), [SIG Sauer](https://www.sigsauer.com/blog/how-to-zero-a-red-dot-sight-on-a-pistol) |

### Developer docs

| Odyssey moment | Sentence we use | Based on |
|---|---|---|
| Index panic | "Panics if `index` is out of bounds." | [Rust std](https://raw.githubusercontent.com/rust-lang/rust/master/library/alloc/src/vec/mod.rs) |
| Forwarded errors | "Other errors may also be returned according to [`Client::connect`]." | [Rust std](https://raw.githubusercontent.com/rust-lang/rust/master/library/std/src/fs.rs) |
| Safety list opener | "Callers of this function are responsible that these preconditions are satisfied:" | [Rust std](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/str/mod.rs) |
| C# constructor | "Initializes a new instance of the **Client** class." | [.NET](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Constructor.md) |
| C# `Dispose` | "Releases the resources used by the current instance of the **Client** class." | [.NET](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Method.md) |
| C# `Task` return | "A task object that, when awaited, produces [the result]." | [.NET](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Returns%3A-Methods.md) |
| Sample output | "The output is similar to the following example:" | [Microsoft Learn](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/main/articles/storage/blobs/storage-quickstart-blobs-python.md), [Embassy](https://raw.githubusercontent.com/embassy-rs/embassy/main/docs/pages/getting_started.adoc) |
| Troubleshooting entry | "This issue occurs when …" then "To resolve this issue, …" | [GitLab](https://gitlab.com/gitlab-org/gitlab/-/raw/master/doc/development/documentation/topic_types/troubleshooting.md) |
| Changelog preamble | "All notable changes to this project will be documented in this file." | [Keep a Changelog](https://raw.githubusercontent.com/olivierlacan/keep-a-changelog/main/CHANGELOG.md), [Embassy](https://raw.githubusercontent.com/embassy-rs/embassy/main/embassy-nrf/CHANGELOG.md) |
| License | "This project is licensed under the [MIT license]." | [Tokio](https://raw.githubusercontent.com/tokio-rs/tokio/master/README.md) |
| Contribution clause | "Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Odyssey by you shall be licensed as MIT, without any additional terms or conditions." | [Tokio](https://raw.githubusercontent.com/tokio-rs/tokio/master/README.md), [Embassy](https://raw.githubusercontent.com/embassy-rs/embassy/main/README.md) |

## Sources

Every page this guide is based on, by company.

- Nintendo: [How to pair Joy-Con controllers](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22416); [Disconnect controllers](https://en-americas-support.nintendo.com/app/answers/detail/a_id/47764/); [Pro Controller USB cable](https://en-americas-support.nintendo.com/app/answers/detail/a_id/27784/); [Update controller firmware](https://en-americas-support.nintendo.com/app/answers/detail/a_id/26321); [Unable to update the controllers](https://en-americas-support.nintendo.com/app/answers/detail/a_id/27823/p/897/c/898); [How to calibrate the controllers](https://en-americas-support.nintendo.com/app/answers/detail/a_id/22340/~/how-to-calibrate-the-controllers); [How to calibrate motion controls](https://www.nintendo.com/en-gb/Support/Troubleshooting/How-to-Calibrate-Motion-Controls-on-Nintendo-Switch-1549111.html); [Wii cursor not appearing](https://nintendo.co.uk/Support/Wii/Troubleshooting/Wii-Remote-Controllers-amp-Sensor-Bar/Cursor-not-appearing/Cursor-not-appearing-244279.html); [Wii cursor off centre or erratic](https://nintendo.co.uk/Support/Wii/Troubleshooting/Wii-Remote-Controllers-amp-Sensor-Bar/Cursor-is-off-centre-jerky-erratic-disappears-etc-/Cursor-is-off-centre-jerky-erratic-disappears-etc--244285.html).
- Apple: [HIG: Alerts](https://developer.apple.com/design/human-interface-guidelines/alerts); [HIG: Writing](https://developer.apple.com/design/human-interface-guidelines/writing); [DocC: Writing symbol documentation](https://raw.githubusercontent.com/swiftlang/swift-docc/main/Sources/docc/DocCDocumentation.docc/writing-symbol-documentation-in-your-source-files.md); [If your AirPods won't connect](https://support.apple.com/118576); [Update AirPods firmware](https://support.apple.com/en-us/106340); [If you can't connect a Magic accessory](https://support.apple.com/ht204540); [Set up Magic accessories](https://support.apple.com/119917); [Connect a Bluetooth device to a Mac](https://support.apple.com/en-om/guide/mac-help/blth1004/mac); [If you can't pair Apple Pencil](https://support.apple.com/en-us/108788); [If an error occurred while updating Apple Studio Display](https://support.apple.com/en-my/118251); [Update Apple Watch](https://support.apple.com/en-us/HT210614); [iPhone recovery mode](https://support.apple.com/118106); [iOS update and restore errors](https://support.apple.com/108308); [Set up Apple TV](https://support.apple.com/102451); [Xcode 16 release notes](https://developer.apple.com/documentation/xcode-release-notes/xcode-16-release-notes).
- Microsoft and Xbox: [Use simple words, concise sentences](https://learn.microsoft.com/en-us/style-guide/word-choice/use-simple-words-concise-sentences); [Describing interactions with UI](https://learn.microsoft.com/en-gb/style-guide/procedures-instructions/describing-interactions-with-ui); [Windows app writing style](https://learn.microsoft.com/en-ie/windows/apps/design/style/writing-style); [Windows error messages](https://learn.microsoft.com/windows/win32/uxguide/mess-error), [warnings](https://learn.microsoft.com/windows/win32/uxguide/mess-warn), [confirmations](https://learn.microsoft.com/windows/win32/uxguide/mess-confirm), [wizards](https://learn.microsoft.com/en-ie/Windows/Win32/uxguide/win-wizards); [Windows Admin Center UI text style guide](https://learn.microsoft.com/en-us/windows-server/manage/windows-admin-center/extend/guides/ui-text-style-guide); [Dialogs](https://learn.microsoft.com/en-us/windows/apps/design/controls/dialogs-and-flyouts/dialogs), [toggle switches](https://learn.microsoft.com/en-us/windows/apps/design/controls/toggles); [Pair a Bluetooth device in Windows](https://support.microsoft.com/en-US/windows/pair-a-bluetooth-device-in-windows-2be7b51f-6ae9-b757-a3b9-95ee40c3e242); [Fix Bluetooth problems](https://support.microsoft.com/en-us/windows/hardware/bluetooth/fix-bluetooth-problems-in-windows), [Bluetooth not connecting](https://support.microsoft.com/en-us/windows/hardware/bluetooth/troubleshoot-bluetooth-not-connecting-in-windows); [Windows Update FAQ](https://support.microsoft.com/en-us/windows/windows-update-faq-8a903416-6f45-0718-f5c7-375e92dddeb2); [Windows HDR Calibration](https://support.microsoft.com/en-gb/windows/hardware/display-graphics/calibrate-your-hdr-display-using-the-windows-hdr-calibration-app); [Kinect for Windows placement](https://learn.microsoft.com/en-us/previous-versions/windows/kinect-1.8/hh855356(v=ieb.10)); [Visual Studio offline installation](https://learn.microsoft.com/en-us/visualstudio/ide/create-an-offline-installation-of-visual-studio); [Azure Blob quickstart source](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/main/articles/storage/blobs/storage-quickstart-blobs-python.md); .NET API docs wiki: [method](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Method.md), [class](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Class.md), [constructor](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Summary%3A-Constructor.md), [returns](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Returns%3A-Methods.md), [property value](https://raw.githubusercontent.com/wiki/dotnet/dotnet-api-docs/Property-Value.md); [Xbox: connect a controller to a PC](https://support.xbox.com/en-US/help/hardware-network/controller/connect-xbox-wireless-controller-to-pc); [Xbox: controller won't connect](https://support.xbox.com/en-US/help/hardware-network/controller/wireless-controller-solution).
- Sony PlayStation: [DualSense support](https://www.playstation.com/en-us/support/hardware/dualsense-controller-support/); [Pair a DualSense controller](https://www.playstation.com/en-us/support/hardware/pair-dualsense-controller-bluetooth/); [PS VR2 setup](https://www.playstation.com/en-us/support/hardware/ps-vr2-set-up/); [PS VR2 on PC troubleshooting](https://playstation.com/en-gb/support/hardware/pc-ps-vr2-troubleshoot).
- Meta: [Pair Meta Quest Touch controllers](https://www.meta.com/help/quest/967070027432609/); [Tracking environment](https://www.meta.com/help/quest/889793039325956/).
- Google: [Developer style guide: voice and tone](https://developers.google.com/style/tone); [Developer style guide: procedures](https://developers.google.com/style/procedures); [Material Design: writing](https://m1.material.io/style/writing.html), [errors](https://m1.material.io/patterns/errors.html).
- Logitech: [Pair to a Logi Bolt receiver](https://support.logi.com/hc/en-150/articles/39880667783063-How-do-I-pair-my-mouse-or-keyboard-to-a-new-Logi-Bolt-receiver); [Troubleshoot background firmware updates](https://support.logi.com/hc/en-us/articles/35063371287319-Troubleshoot-the-Background-Device-Firmware-Update); [Device stopped working during a firmware update](https://support.logi.com/hc/articles/31423137031191-Mouse-or-keyboard-stopped-working-during-firmware-update-and-blinks-red-and-green); [Device stuck in bootloader mode](https://support.logi.com/hc/en-ca/articles/360050317534-Unpaired-device-stuck-in-bootloader-mode).
- Elgato: [Stream Deck Neo firmware update](https://help.elgato.com/hc/en-us/articles/26575074499853-Elgato-Stream-Deck-Neo-Firmware-Update); [Stream Deck: update device firmware](https://help.elgato.com/hc/en-us/articles/4412175612429-Stream-Deck-Update-Device-Firmware).
- Garmin: [Updating the software using Garmin Express](https://www8.garmin.com/manuals/webhelp/edge520/EN-US/GUID-B53296DF-CC85-48A0-B348-EF495665DD46.html).
- HTC VIVE: [Updating the controller firmware](https://www.vive.com/au/support/vive-pro2/category_howto/updating-the-controller-firmware.html).
- Shooting and training tools: [SIG Sauer: how to zero a red dot sight on a pistol](https://www.sigsauer.com/blog/how-to-zero-a-red-dot-sight-on-a-pistol); [Vortex: sight in your rifle in three shots](https://vortexoptics.com/blog/how-to-sight-in-your-hunting-rifle-in-three-shots-or-less.html); MantisX: [instructions](https://mantisx.com/pages/mantisx-instructions), [instruction guide](https://train.mantisx.com/instructions/), [Laser Academy setup](https://mantisx.com/pages/laser-academy-initial-setup); [NextLevel SIRT training manual](https://shop.actiontarget.com/images/NLT%20SIRT%20110%20Pro%20Training%20Manual.pdf); [Laser Ammo short throw camera setup guide](https://www.opticsforyou.com/i/pdf/opplanet-laser-ammo-short-throw-camera-setup-guide-pdf.pdf); [ShootOFF: using the projector arena](https://github.com/phrack/ShootOFF/wiki/Using-the-Projector-Arena/12510611b47c6c7aff73f2f8a38ef59a3400fbb7); Tobii: [get started](https://help.tobii.com/hc/en-us/articles/213676709-Get-started-with-your-Eye-Tracker), [calibration](https://help.tobii.com/hc/en-us/articles/115003827934).
- Install and tools: [Tailscale: install on Linux](https://tailscale.com/docs/install/linux); [Docker: Linux post-install](https://docs.docker.com/engine/install/linux-postinstall/), [Desktop settings](https://docs.docker.com/desktop/settings-and-maintenance/settings/); [Trezor: udev rules](https://trezor.io/guides/trezorctl/udev-rules); [Arduino: fix udev rules](https://support.arduino.cc/hc/en-us/articles/9005041052444-Fix-udev-rules-on-Linux); [Stripe: set up your development environment](https://docs.stripe.com/get-started/development-environment?lang=python).
- Developer docs:
  - Rust: [API Guidelines, documentation](https://rust-lang.github.io/api-guidelines/documentation.html), [RFC 1574](https://rust-lang.github.io/rfcs/1574-more-api-documentation-conventions.html), std sources for [`Vec`](https://raw.githubusercontent.com/rust-lang/rust/master/library/alloc/src/vec/mod.rs), [`fs`](https://raw.githubusercontent.com/rust-lang/rust/master/library/std/src/fs.rs), [`slice`](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/slice/mod.rs), [`str`](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/str/mod.rs), [`CStr`](https://raw.githubusercontent.com/rust-lang/rust/master/library/core/src/ffi/c_str.rs).
  - [libusb `core.c`](https://raw.githubusercontent.com/libusb/libusb/master/libusb/core.c).
  - [Javadoc doc comment spec](https://docs.oracle.com/en/java/javase/21/docs/specs/javadoc/doc-comment-spec.html).
  - Python: [devguide markup](https://raw.githubusercontent.com/python/devguide/main/documentation/markup.rst), [`datetime` docs](https://docs.python.org/3/library/datetime.html).
  - GitLab: [deprecations](https://gitlab.com/gitlab-org/gitlab/-/raw/master/doc/development/documentation/styleguide/deprecations_and_removals.md), [troubleshooting topics](https://gitlab.com/gitlab-org/gitlab/-/raw/master/doc/development/documentation/topic_types/troubleshooting.md).
  - Keep a Changelog: [1.1.0](https://keepachangelog.com/en/1.1.0/), [2.0.0](https://keepachangelog.com/en/2.0.0/), [its own changelog](https://raw.githubusercontent.com/olivierlacan/keep-a-changelog/main/CHANGELOG.md).
  - Decision records: [Nygard](https://cognitect.com/blog/2011/11/15/documenting-architecture-decisions), [MADR](https://adr.github.io/madr).
  - GitHub: [about READMEs](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/customizing-your-repository/about-readmes), [issue forms](https://raw.githubusercontent.com/github/docs/main/content/communities/using-templates-to-encourage-useful-issues-and-pull-requests/syntax-for-issue-forms.md).
  - READMEs: [Tokio](https://raw.githubusercontent.com/tokio-rs/tokio/master/README.md), [Embassy](https://raw.githubusercontent.com/embassy-rs/embassy/main/README.md), [Embassy getting started](https://raw.githubusercontent.com/embassy-rs/embassy/main/docs/pages/getting_started.adoc), [Embassy nRF changelog](https://raw.githubusercontent.com/embassy-rs/embassy/main/embassy-nrf/CHANGELOG.md).
  - Firmware: [Zephyr board template](https://raw.githubusercontent.com/zephyrproject-rtos/zephyr/main/doc/templates/board.tmpl), [MicroPython Pico](https://micropython.org/download/RPI_PICO/).
