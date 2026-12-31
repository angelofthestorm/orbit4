# Game compatibility

Every result comes from a real test. Games that are not listed have not been tested. The website reads this same list.

| Game | Title ID | Region | Status | Speed | Game version | Orbit4 | Tested | Notes |
|---|---|---|---|---|---|---|---|---|
| Dead Cells | CUSA11253 | US | In game | 60 fps | 01.00 | 0.2.0 | 2026-12-24 | Runs start and play. Not tested beyond the first area. |
| Gimmick! 2 | CUSA50059 | US | In game | 60 fps | 01.00 | 0.2.0 | 2026-12-24 | Slows to between 4 and 30 fps while the star is out. Only the first level is tested. |
| Minecraft | CUSA00744 | US | In game | 50 to 60 fps | 01.00, 03.26 | 0.2.7 | 2026-12-24 | Worlds load and play, with or without the update. Worlds are saved and can be loaded again after a restart. |
| Mortal Kombat 11 | CUSA11518 | US | In game | 50 to 60 fps | 01.00 | 0.2.14 | 2026-12-30 | Fights and Klassic Towers play. Menus run at 30 fps. Story mode stops the game, because its movies cannot be played yet. The first start compiles shaders for one to three minutes and shows how many are left; new scenes add a few more. A likely cause of the crash seen while a match loads was removed in 0.2.14. |

## What each status means

| Status | Meaning |
|---|---|
| Playable | Can be finished with no serious faults |
| In game | Reaches gameplay, but has faults or has not been finished |
| Intro | Shows a picture, but stops before gameplay |
| Loadable | Starts, but shows only a black screen |
| Nothing | Does not start |

Speeds were measured on one PC. Yours may differ.

## Adding a result

[Report a game](https://github.com/angelofthestorm/orbit4/issues/new?template=compatibility.yml), or send a pull request that adds a row to the first table. Keep the games in alphabetical order, use one row for each title ID, and write the status exactly as it appears above.
