#pragma once

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string_view>

#include "log.hpp"

struct Config {
  int num_hosts = 2;

  static void usage(const char *prog) {
    fprintf(stderr, "usage: %s [--hosts N] \n", prog);
  }

  static Config parse(int argc, char **argv) {
    Config c;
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
      if (a == "--hosts")
        c.num_hosts = atoi(need(i, "--hosts"));
    }
    POC_LOG(INFO, "Args: hosts=%d", c.num_hosts);
    return c;
  }
};
