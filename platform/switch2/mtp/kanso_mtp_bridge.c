#include "kanso_mtp_bridge.h"

#include <stdio.h>
#include <string.h>
#include <switch.h>

#include "mtp.h"
#include "status.h"
#include "transport.h"

static bool g_mtp_active = false;
static bool g_mtp_tp_up = false;
static bool g_mtp_inited = false;
static bool g_mtp_thread_alive = false;
static volatile int g_mtp_stop = 0;
static Thread g_mtp_thread;
static char g_mtp_serial[32] = "KANSO0000001";

static void read_console_serial(char *out, size_t sz) {
    snprintf(out, sz, "KANSO0000001");
    if (R_SUCCEEDED(setsysInitialize())) {
        SetSysSerialNumber sn;
        if (R_SUCCEEDED(setsysGetSerialNumber(&sn)) && sn.number[0]) {
            snprintf(out, sz, "%s", sn.number);
        }
        setsysExit();
    }
}

static void mtp_worker_fn(void *arg) {
    (void)arg;
    mtp_run();
}

void kanso_usb_mtp_shutdown(void) {
    if (!g_mtp_active && !g_mtp_thread_alive && !g_mtp_tp_up && !g_mtp_inited) {
        return;
    }
    g_mtp_stop = 1;
    if (g_mtp_thread_alive) {
        threadWaitForExit(&g_mtp_thread);
        threadClose(&g_mtp_thread);
        g_mtp_thread_alive = false;
    }
    if (g_mtp_tp_up) {
        tp_exit();
        g_mtp_tp_up = false;
    }
    if (g_mtp_inited) {
        mtp_exit();
        g_mtp_inited = false;
    }
    g_mtp_active = false;
}

void kanso_usb_mtp_set_enabled(bool enabled) {
    if (!enabled) {
        kanso_usb_mtp_shutdown();
        return;
    }
    if (g_mtp_active) {
        return;
    }

    status_init();
    status_set_state(ST_STARTING);
    g_mtp_stop = 0;
    read_console_serial(g_mtp_serial, sizeof(g_mtp_serial));
    tp_set_serial(g_mtp_serial);
    tp_set_stop_flag(&g_mtp_stop);

    static const char k_version[] = "Kanso 0.1.1";
    mtp_config_t cfg = {
        .root_path = "sdmc:/",
        .storage_desc = "SD Card",
        .manufacturer = "Nintendo",
        .model = "Switch 2",
        .friendly_name = "Kanso (Switch 2)",
        .version = k_version,
        .serial = g_mtp_serial,
        .stop = &g_mtp_stop,
    };

    if (!mtp_init(&cfg)) {
        status_set_error("Failed to initialize MTP buffers");
        g_mtp_active = true;
        return;
    }
    g_mtp_inited = true;

    if (tp_init() != TP_OK) {
        u32 rc = tp_last_result();
        status_set_error("USB setup failed (%s): %04u-%04u", tp_last_step(),
                         2000 + R_MODULE(rc), R_DESCRIPTION(rc));
        mtp_exit();
        g_mtp_inited = false;
        g_mtp_active = true;
        return;
    }
    g_mtp_tp_up = true;

    Result rc = threadCreate(&g_mtp_thread, mtp_worker_fn, NULL, NULL, 0x20000, 0x30, -2);
    if (R_SUCCEEDED(rc)) {
        rc = threadStart(&g_mtp_thread);
        if (R_SUCCEEDED(rc)) {
            g_mtp_thread_alive = true;
        } else {
            threadClose(&g_mtp_thread);
        }
    }
    if (!g_mtp_thread_alive) {
        status_set_error("MTP thread start failed: 0x%x", rc);
        tp_exit();
        g_mtp_tp_up = false;
        mtp_exit();
        g_mtp_inited = false;
    }
    g_mtp_active = true;
}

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
) {
    if (!g_mtp_active) {
        if (state) *state = KANSO_MTP_OFF;
        if (speed_mps) *speed_mps = 0;
        if (dir) *dir = 0;
        if (done) *done = 0;
        if (total) *total = 0;
        if (speed_kbs) *speed_kbs = 0;
        if (files_received) *files_received = 0;
        if (name_buf && name_cap > 0) name_buf[0] = '\0';
        return false;
    }

    app_status_t st;
    status_snapshot(&st);

    int32_t mapped = KANSO_MTP_STARTING;
    switch (st.state) {
        case ST_STARTING:      mapped = KANSO_MTP_STARTING; break;
        case ST_WAITING_CABLE: mapped = KANSO_MTP_WAITING_CABLE; break;
        case ST_CONNECTED:     mapped = KANSO_MTP_CONNECTED; break;
        case ST_SESSION:       mapped = KANSO_MTP_SESSION; break;
        case ST_TRANSFER:      mapped = KANSO_MTP_TRANSFERRING; break;
        case ST_ERROR:         mapped = KANSO_MTP_ERROR; break;
    }

    uint32_t kbs = 0;
    if (st.state == ST_TRANSFER && st.start_ms > 0) {
        uint64_t elapsed = status_now_ms() - st.start_ms;
        if (elapsed > 0) {
            kbs = (uint32_t)((st.done * 1000ull) / (elapsed * 1024ull));
        }
    }

    if (state) *state = mapped;
    if (speed_mps) *speed_mps = st.usb_speed_mps;
    if (dir) *dir = (int32_t)st.dir;
    if (done) *done = st.done;
    if (total) *total = st.total;
    if (speed_kbs) *speed_kbs = kbs;
    if (files_received) *files_received = st.files_to_switch;
    if (name_buf && name_cap > 0) {
        if (st.state == ST_ERROR && st.error[0]) {
            snprintf(name_buf, name_cap, "%s", st.error);
        } else {
            snprintf(name_buf, name_cap, "%s", st.name);
        }
    }
    return true;
}
