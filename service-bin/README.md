# Service binary drop

`scripts/build-service.ps1` builds the privileged service and copies
`ByMeVPNService.exe` here. The Tauri bundle then ships this folder as
`<install dir>\service\`, where the ByMeVPN installer registers it.

The file is a build artifact and is not committed. This placeholder keeps the
resource directory present so a checked-out tree can still be configured.
