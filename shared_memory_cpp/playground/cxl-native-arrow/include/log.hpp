// log.hpp — RUST_LOG-style: POC_LOG=debug|info, off by default
#pragma once
#include <cstdio>
#include <cstdlib>
#include <cstring>

namespace poc {
enum LogLevel { OFF = 0, INFO = 1, DEBUG = 2, TRACE = 3 };
inline LogLevel log_level() {
  static LogLevel lvl = [] {
    const char *e = getenv("CPP_LOG");
    if (!e) {
      return OFF;
    }
    return strcmp(e, "trace") == 0   ? TRACE
           : strcmp(e, "debug") == 0 ? DEBUG
           : strcmp(e, "info") == 0  ? INFO
                                     : OFF;
  }();
  return lvl;
}
} // namespace poc

#define POC_LOG(level, fmt, ...)                                               \
  do {                                                                         \
    if (poc::log_level() >= poc::level)                                        \
      fprintf(stderr, "[%s] " fmt "\n", #level, ##__VA_ARGS__);                \
  } while (0)
