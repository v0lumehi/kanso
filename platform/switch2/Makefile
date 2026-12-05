ifeq ($(strip $(DEVKITPRO)),)
$(error "Please set DEVKITPRO in your environment.")
endif

include $(DEVKITPRO)/libounce/switch2_rules

TARGET      := kanso
BUILD       := build
ROOT        := ../..
RUST_LIB    := $(ROOT)/target/aarch64-unknown-none/release/libkanso_switch.a
ICON        := $(ROOT)/assets/icon.jpg
OUT_NRO     := $(ROOT)/build/$(TARGET).nro

ARCH        := $(SWITCH2_CPU) -mtp=soft -fPIE
CFLAGS      := -O2 -Wall -ffunction-sections -fdata-sections $(ARCH) -D__SWITCH__ -D__SWITCH2__ \
               -I$(PORTLIBS_SWITCH2)/include -I$(LIBNX)/include -I$(PORTLIBS)/include
LDFLAGS     := -specs=$(LIBNX)/switch.specs $(ARCH) -Wl,--gc-sections -Wl,-Map,$(BUILD)/$(TARGET).map
LIBPATHS    := -L$(PORTLIBS_SWITCH2)/lib -L$(LIBNX)/lib -L$(PORTLIBS)/lib
LIBS        := -lEGL -lGLESv2 -lglapi -ldrm_nouveau -lzstd -lnx -lm

CC          := $(PREFIX)gcc

.PHONY: all clean

all: $(OUT_NRO)

$(BUILD):
	@mkdir -p $(BUILD)

$(ROOT)/build:
	@mkdir -p $(ROOT)/build

$(BUILD)/platform_switch2.o: platform_switch2.c ../common/kanso_unpack.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/kanso_unpack.o: ../common/kanso_unpack.c ../common/kanso_unpack.h | $(BUILD)
	$(CC) $(CFLAGS) -c $< -o $@

$(BUILD)/$(TARGET).elf: $(BUILD)/platform_switch2.o $(BUILD)/kanso_unpack.o $(RUST_LIB)
	$(CC) $(LDFLAGS) $(BUILD)/platform_switch2.o $(BUILD)/kanso_unpack.o $(RUST_LIB) $(LIBPATHS) $(LIBS) -o $@

$(BUILD)/$(TARGET).nacp: | $(BUILD)
	nacptool --create "Kanso" "Kanso Contributors" "0.1.0" $@

$(OUT_NRO): $(BUILD)/$(TARGET).elf $(BUILD)/$(TARGET).nacp $(ICON) | $(ROOT)/build
	elf2nro $(BUILD)/$(TARGET).elf $@ --icon=$(ICON) --nacp=$(BUILD)/$(TARGET).nacp

clean:
	rm -rf $(BUILD) $(OUT_NRO)
