// Updates from inside the plugin: looks once a day for a newer signed package, asks, downloads it, checks it and
// opens Apple's installer after the host is closed. macOS only.
#pragma once
#ifdef __cplusplus
extern "C" {
#endif

// Called once, when the plugin is set up. All strings are copied.
//   id       which package this is, in the feed (part of what's signed)
//   name     as shown to the user
//   version  the installed one, eg. "1.9"
//   url      folder of the feed, https, with a slash at the end
//   key      base64 of the P-256 public key the feed is signed with (uncompressed point)
void upd_start(const char* id, const char* name, const char* version, const char* url, const char* key);

// Label for the button. The pointer stays valid for as long as the process
const char* upd_label(void);

// The button was pressed. Returns at once, everything else happens in the background
void upd_click(void);

#ifdef __cplusplus
}
#endif
