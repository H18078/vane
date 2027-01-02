#ifndef IDENTITY_PROBE_IOS_H
#define IDENTITY_PROBE_IOS_H
/* Runs the identity-window probe suite once and returns a static
 * newline-separated "key=value" report. Not thread-safe; call once. */
const char *ios_identity_probe(void);
#endif
