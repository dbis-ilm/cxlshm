#pragma once

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string_view>

#include "../cli.hpp"
#include "../log.hpp"

namespace cxl_arrow {

enum class Mode { Volcano, Morsel };

struct CXLArrowCfg : Config {
  int64_t rows = 10'000'000;
  int64_t batch = 8192; // volcano batch size == morsel size
  int32_t date_limit = 1600;
  int workers = 1; // consumed by the morsel path; 1 keeps volcano
  Mode mode = Mode::Volcano;

  const char *mode_str() const {
    return mode == Mode::Volcano ? "volcano" : "morsel";
  }

  static void usage(const char *prog) {
    fprintf(stderr,
            "usage: %s [--hosts N] [--rows N] [--batch N] [--date-limit D]\n"
            "          [--workers N] [--mode volcano|morsel]\n",
            prog);
  }

  static CXLArrowCfg parse(int argc, char **argv) {
    CXLArrowCfg c;
    auto need = [&](int &i, const char *flag) -> const char * {
      if (++i >= argc) {
        fprintf(stderr, "%s requires a value\n", flag);
        usage(argv[0]);
        exit(1);
      }
      return argv[i];
    };
    for (int i = 1; i < argc; ++i) {
      std::string_view a = argv[i];
      if (a == "--rows")
        c.rows = atoll(need(i, "--rows"));
      else if (a == "--batch")
        c.batch = atoll(need(i, "--batch"));
      else if (a == "--date-limit")
        c.date_limit = atoi(need(i, "--date-limit"));
      else if (a == "--workers")
        c.workers = atoi(need(i, "--workers"));
      else if (a == "--mode") {
        std::string_view m = need(i, "--mode");
        if (m == "volcano")
          c.mode = Mode::Volcano;
        else if (m == "morsel")
          c.mode = Mode::Morsel;
        else {
          fprintf(stderr, "--mode: volcano|morsel\n");
          exit(1);
        }
      } else {
        usage(argv[0]);
        exit(1);
      }
    }
    POC_LOG(INFO, "Args: rows=%ld batch=%ld date_limit=%d workers=%d mode=%s",
            (long)c.rows, (long)c.batch, c.date_limit, c.workers, c.mode_str());
    return c;
  }
};

} // namespace cxl_arrow
