# TODO: keyword in a comment
CC ?= clang
CFLAGS := -Wall -O2 $(EXTRA)
SOURCES = $(wildcard src/*.c)
OBJECTS = $(SOURCES:.c=.o)

.PHONY: all clean

all: sample

sample: $(OBJECTS)
	$(CC) $(CFLAGS) -o $@ $^

%.o: %.c
	@echo "compiling $<"
	$(CC) $(CFLAGS) -c $< -o $@

ifeq ($(DEBUG),1)
CFLAGS += -g
endif

clean:
	rm -f $(OBJECTS) sample
