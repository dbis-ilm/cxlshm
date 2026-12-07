#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <thread>
#include <vector>

#include "cli.hpp"
#include <shm-cxl.hpp>

// Workload entry points: you refactor each main_X.cpp into one of these.
// The segment is pre-constructed by this dispatcher; the workload just
// uses it. argc/argv are the flags after the workload name.
using WorkloadFn = int (*)(CXLSharedSegment &, int, char **);

int run_arrow(CXLSharedSegment &, int, char **);
int run_arrow_bench_cxl(CXLSharedSegment &, int, char **);
int run_arrow_ds(CXLSharedSegment &, int, char **);

static void usage(const char *prog) {
  fprintf(stderr,
          "usage: %s <workload> [flags]\n"
          "  workloads: arrow, arrow-bench-cxl, "
          "arrow-ds\n",
          prog);
}

int main(int argc, char **argv) {
  if (argc < 2) {
    usage(argv[0]);
    return 1;
  }
  const std::string_view wl = argv[1];

  WorkloadFn fn = nullptr;
  if (wl == "arrow")
    fn = run_arrow;
  else if (wl == "arrow-bench-cxl")
    fn = run_arrow_bench_cxl;
  else if (wl == "arrow-ds")
    fn = run_arrow_ds;

  if (!fn) {
    fprintf(stderr, "unknown workload: %.*s\n", (int)wl.size(), wl.data());
    usage(argv[0]);
    return 1;
  }

  // Common config from the flags after the workload name.
  Config cfg = Config::parse(argc - 1, argv + 1);

  // ---- backing region + segment options -------------------------------
  auto opts = CXLSharedSegmentDefaultOptions();
  opts.num_hosts = cfg.num_hosts;
  opts.mem.alloc = CXLAllocVariant::Bump;
  opts.mem.size_cl = (1ULL << 32) / 64;

  const char *local = std::getenv("CXL_SHM_USE_LOCAL_DRAM");

  if (!local) {
    // ---- CXL mode: one process per host, discovery runs ---------------
    // The wrapper opens the dax device; preferred_machine_id stays 0.
    CXLSharedSegment seg(opts);
    return fn(seg, argc - 1, argv + 1);
  }

  // ---- local mode: one process, N threads ----------------------------
  // Open the region once. All threads share it.
  CXLDev dev = open_host_memory_as_daxdev(opts);
  opts.size = dev.size;

  // Leader (host 1) constructs on the main thread first: init writes all
  // segment structures. Followers must not race this.
  opts.preferred_machine_id = 1;
  CXLSharedSegment leader_seg(opts); // needs a (ptr, opts) ctor
  // or: CXLSharedSegment leader_seg(opts); if the wrapper re-uses the
  // already-opened dev. Your call on the wrapper shape.

  std::vector<std::thread> threads;
  for (int h = 2; h <= cfg.num_hosts; ++h) {
    threads.emplace_back([&, h] {
      SharedMemSegmentOptions follower_opts = opts;
      follower_opts.preferred_machine_id = static_cast<uint16_t>(h);
      CXLSharedSegment seg(follower_opts);
      fn(seg, argc - 1, argv + 1);
    });
  }

  // Leader runs on the main thread.
  int rc = fn(leader_seg, argc - 1, argv + 1);

  for (auto &t : threads)
    t.join();
  return rc;
}
