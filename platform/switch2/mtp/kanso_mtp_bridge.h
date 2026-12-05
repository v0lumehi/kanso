#ifndef KANSO_MTP_BRIDGE_H
#define KANSO_MTP_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum {
    KANSO_MTP_OFF = 0,
    KANSO_MTP_STARTING = 1,
    KANSO_MTP_WAITING_CABLE = 2,
    KANSO_MTP_CONNECTED = 3,
    KANSO_MTP_SESSION = 4,
    KANSO_MTP_TRANSFERRING = 5,
    KANSO_MTP_ERROR = 6,
};

void kanso_usb_mtp_set_enabled(bool enabled);
void kanso_usb_mtp_shutdown(void);
bool kanso_usb_mtp_poll(
    int32_t *state,
    uint32_t *speed_mps,
    int32_t *dir,
    uint64_t *done,
    uint64_t *total,
    uint32_t *speed_kbs,
    uint32_t *files_received,
    char *name_buf,
    size_t name_cap
);

#endif
