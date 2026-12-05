ifeq ($(strip $(DEVKITPRO)),)
$(error "Please set DEVKITPRO in your environment.")
endif

include $(DEVKITPRO)/libounce/switch2_rules

TARGET      := kanso
LOADER      := kanso-loader
BUILD       := build
ROOT        := ../..
RUST_LIB    := $(ROOT)/target/aarch64-unknown-none/release/libkanso_switch.a
LOADER_LIB  := $(ROOT)/target/aarch64-unknown-none/release/libkanso_loader.a
ICON        := $(ROOT)/assets/icon.jpg
OUT_NRO     := $(ROOT)/build/$(TARGET).nro
OUT_LOADER  := $(ROOT)/build/$(LOADER).nro

ARCH        := $(SWITCH2_CPU) -mtp=soft -fPIE
CFLAGS      := -O2 -Wall -ffunction-sections -fdata-sections $(ARCH) -D__SWITCH__ -D__SWITCH2__ \
               -Imtp -Iloader -I$(PORTLIBS_SWITCH2)/include -I$(LIBNX)/include -I$(PORTLIBS)/include
LDFLAGS     := -specs=$(LIBNX)/switch.specs $(ARCH) -Wl,--gc-sections -Wl,-Map,$(BUILD)/$(TARGET).map
LOADER_LD   := -specs=$(LIBNX)/switch.specs $(ARCH) -Wl,--gc-sections -Wl,-Map,$(BUILD)/$(LOADER).map
LIBPATHS    := -L$(PORTLIBS_SWITCH2)/lib -L$(LIBNX)/lib -L$(PORTLIBS)/lib
LIBS        := -lEGL -lGLESv2 -lglapi -ldrm_nouveau -lzstd -lnx -lm
LOADER_LIBS := -lnx -lm

MTP_OBJS    := $(BUILD)/mtp_usb_transport.o $(BUILD)/mtp_responder.o \
               $(BUILD)/mtp_objdb.o $(BUILD)/mtp_dataset.o \
               $(BUILD)/mtp_status.o $(BUILD)/mtp_bridge.o
LOADER_OBJS := $(BUILD)/loader_main.o $(BUILD)/loader_shims.o

CC          := $(PREFIX)gcc

.PHONY: all clean

all: $(OUT_NRO) $(OUT_LOADER)

$(BUILD):
	@mkdir -p $(BUILD)

$(ROOT)/build:
	@mkdir -p $(ROOT)/build

$(BUILD)/platform_switch2.o: platform_switch2.c ../common/kanso_unpack.h mtp/kanso_mtp_bridge.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/kanso_unpack.o: ../common/kanso_unpack.c ../common/kanso_unpack.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/mtp_usb_transport.o: mtp/usb_transport.c mtp/transport.h mtp/status.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/mtp_responder.o: mtp/mtp.c mtp/mtp.h mtp/transport.h mtp/objdb.h mtp/dataset.h mtp/status.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/mtp_objdb.o: mtp/objdb.c mtp/objdb.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/mtp_dataset.o: mtp/dataset.c mtp/dataset.h mtp/transport.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/mtp_status.o: mtp/status.c mtp/status.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/mtp_bridge.o: mtp/kanso_mtp_bridge.c mtp/kanso_mtp_bridge.h mtp/mtp.h mtp/transport.h mtp/status.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/$(TARGET).elf: $(BUILD)/platform_switch2.o $(BUILD)/kanso_unpack.o $(MTP_OBJS) $(RUST_LIB)
	$(CC) $(LDFLAGS) $(BUILD)/platform_switch2.o $(BUILD)/kanso_unpack.o $(MTP_OBJS) $(RUST_LIB) $(LIBPATHS) $(LIBS) -o $@

$(BUILD)/$(TARGET).nacp: Makefile | $(BUILD)
	nacptool --create "Kanso" "Kanso Contributors" "0.1.1" $@

$(OUT_NRO): $(BUILD)/$(TARGET).elf $(BUILD)/$(TARGET).nacp $(ICON) | $(ROOT)/build
	elf2nro $(BUILD)/$(TARGET).elf $@ --icon=$(ICON) --nacp=$(BUILD)/$(TARGET).nacp

$(BUILD)/loader_main.o: loader/kanso_loader_main.c loader/kanso_loader_ffi.h loader/nnsdk_shims.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/loader_shims.o: loader/nnsdk_shims.c loader/kanso_loader_ffi.h loader/nnsdk_shims.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/$(LOADER).elf: $(LOADER_OBJS) $(LOADER_LIB)
	$(CC) $(LOADER_LD) $(LOADER_OBJS) $(LOADER_LIB) $(LIBPATHS) $(LOADER_LIBS) -o $@

$(BUILD)/$(LOADER).nacp: Makefile | $(BUILD)
	nacptool --create "Kanso Loader" "Kanso Contributors" "0.1.1" $@

$(OUT_LOADER): $(BUILD)/$(LOADER).elf $(BUILD)/$(LOADER).nacp $(ICON) | $(ROOT)/build
	elf2nro $(BUILD)/$(LOADER).elf $@ --icon=$(ICON) --nacp=$(BUILD)/$(LOADER).nacp

clean:
	rm -rf $(BUILD) $(OUT_NRO) $(OUT_LOADER)
