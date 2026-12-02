# gnome-mcp-search

Provides GNOME desktop search, trash, and bookmark operations:
- **`search_files_indexed`:** Queries GNOME LocalSearch3 / Tracker3 (`localsearch` / `tracker3` CLI SPARQL/FTS engine) for instant indexed full-text and filename matches across user folders.
- **`search_shell_providers`:** Discovers installed GNOME Shell `SearchProvider2` manifests (`/usr/share/gnome-shell/search-providers` and Flatpak exports) and queries apps like GNOME Calculator, Characters, Clocks, Contacts, Settings, and Files directly over Session D-Bus.
- **`trash_list` / `trash_move_item` / `trash_restore_item`:** Safe, reversible `gio::File` XDG Trash operations (`trash:///`) so agents never need destructive `rm` on user files.
- **`bookmarks_list_gtk`:** Reads user file-manager sidebar bookmarks from `~/.config/gtk-3.0/bookmarks`.
