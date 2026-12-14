# daqr: the standalone CLI of daqr.h, its conformance runs and its fuzzing.
#
#   make                  build ./daqr
#   make test             conformance/tools/check.py and extract.py against ./daqr
#   make test SAN=1       the same against ./daqr-san (ASan and UBSan)
#   make fuzz             libFuzzer on daqr_interpret (FUZZ_MODE=0/1/2, FUZZ_TIME seconds)
#
# Needs libzstd. WAH (https://github.com/lifthrasiir/wah) is vendored: wah.h and wahjit.h of
# version 2691; WAH=DIR takes them from another checkout.

WAH ?= .
PYTHON ?= python3.14
JOBS ?= $(shell getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)
CFLAGS ?= -O2
SANFLAGS ?= -O1 -g -fno-omit-frame-pointer -fsanitize=address,undefined -fno-sanitize-recover=undefined
ZSTD_CFLAGS ?= $(shell pkg-config --cflags libzstd 2>/dev/null)
ZSTD_LIBS ?= $(shell pkg-config --libs libzstd 2>/dev/null || echo -lzstd)
# (libFuzzer: an LLVM clang, not Apple's, e.g. Homebrew's /opt/homebrew/opt/llvm/bin/clang)
FUZZ_CC ?= clang
FUZZ_TIME ?= 600
FUZZ_MODE ?= 0
FUZZ_JOBS ?= $(JOBS)

CONFORMANCE := $(abspath ../conformance)
INCLUDES := -I$(WAH) $(ZSTD_CFLAGS)
LDLIBS := $(ZSTD_LIBS) -lm

ifeq ($(SAN),1)
BIN := daqr-san
else
BIN := daqr
endif

.PHONY: all san test check extract fuzz fuzz-seeds clean

all: daqr

daqr: daqr-main.c daqr.h $(WAH)/wah.h $(WAH)/wahjit.h
	$(CC) -std=c99 $(CFLAGS) $(INCLUDES) daqr-main.c -o $@ $(LDLIBS)

san: daqr-san

daqr-san: daqr-main.c daqr.h $(WAH)/wah.h $(WAH)/wahjit.h
	$(CC) -std=c99 $(SANFLAGS) $(INCLUDES) daqr-main.c -o $@ $(LDLIBS)

test: check extract

# (each prints a line a case and fails on a case failed; a resource failure is allowed of any)
check: $(BIN)
	cd $(CONFORMANCE)/tools && $(PYTHON) check.py -j $(JOBS) --bases --aqr $(abspath $(BIN))

extract: $(BIN)
	cd $(CONFORMANCE)/tools && $(PYTHON) extract.py -j $(JOBS) --bases --aqr $(abspath $(BIN))

daqr-fuzz: daqr.h fuzz.c $(WAH)/wah.h $(WAH)/wahjit.h
	$(FUZZ_CC) -std=c99 -O1 -g -fsanitize=fuzzer,address,undefined -fno-sanitize-recover=undefined $(INCLUDES) \
		-DREGISTRY='"$(CONFORMANCE)/cases/data/"' fuzz.c -o $@ $(LDLIBS)

# the archives of the cases (up to 256 KiB each) to start from
fuzz-seeds:
	mkdir -p $@
	cd $(CONFORMANCE)/tools && $(PYTHON) -c 'import assemble, glob, os, sys; \
		[open(os.path.join(sys.argv[1], os.path.basename(c)[:-4] + ".aqr"), "wb").write(d) \
		 for c in sorted(glob.glob("../cases/*.edn")) \
		 for d in [assemble.assemble(c)[1]] if len(d) <= 262144]' $(abspath $@)

# (FUZZ_MODE: 0 interpreting, 1 repairing first, 2 salvaging; findings in fuzz-crashes/)
fuzz: daqr-fuzz fuzz-seeds
	mkdir -p fuzz-corpus fuzz-crashes fuzz-logs
	cd fuzz-logs && DAQR_FUZZ_MODE=$(FUZZ_MODE) ../daqr-fuzz -jobs=$(FUZZ_JOBS) -workers=$(FUZZ_JOBS) \
		-max_total_time=$(FUZZ_TIME) -max_len=262144 -rss_limit_mb=4096 -timeout=20 \
		-artifact_prefix=../fuzz-crashes/ ../fuzz-corpus ../fuzz-seeds

clean:
	rm -rf daqr daqr-san daqr-fuzz daqr-fuzz.dSYM daqr.dSYM daqr-san.dSYM fuzz-seeds fuzz-logs
