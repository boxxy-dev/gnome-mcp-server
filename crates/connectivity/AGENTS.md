# gnome-mcp-connectivity

Operates GNOME networking, radio, Bluetooth, and power subsystems over System & Session D-Bus:
- **NetworkManager (`org.freedesktop.NetworkManager`):** Connectivity state, active profiles, Wi-Fi radio toggle, deduplicated Wi-Fi access point scanning/listing, and connection activation/deactivation.
- **Bluetooth & Airplane Mode (`org.gnome.SettingsDaemon.Rfkill` + `org.bluez`):** Airplane mode & Bluetooth radio toggles, BlueZ `ObjectManager` peripheral enumeration (with `org.bluez.Battery1` battery levels), and peripheral connect/disconnect.
- **Power & Profiles (`org.freedesktop.UPower` + `PowerProfiles`):** Laptop/peripheral battery health, time-to-empty/full, and power profile switching (`performance`, `balanced`, `power-saver`).
