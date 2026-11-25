#ifndef ORCA_MOBILE_H
#define ORCA_MOBILE_H
char *orca_mobile_page(void);
char *orca_mobile_request(const char *action, const char *value, const char *saved);
void orca_mobile_release(char *text);
#endif
