// Path B: scan allocates directly into CXL via CXLMemoryPool, exchange =
// cxl_batch::share() (flush + 64 B offset message), consumer rebuilds the
// batch in place via from_shared() — no payload copy, no IPC encode/decode.
//
// Handshake at the end: the aggregator broadcasts the result hash; producers
// block in recv_cacheline() until then. Nobody exits while the peer may
// still read its buffers, and every rank learns the global hash.
//
// Run per host: ./db-cxl [num_hosts] [rows] [batch] [date_limit]

#include <cstdlib>
#include <cstdio>

#include <shm-cxl.hpp>

#include "cxl_arrow_pool.hpp"
#include "cxl_native_arrow.hpp"
#include "lineitem.hpp"

namespace {
constexpr uint64_t DONE_MAGIC = 0xDECADEu;  // distinguishes handshake from batch msgs
}

int main(int argc, char **argv) {
  int n_hosts        = argc > 1 ? atoi(argv[1]) : 2;
  int64_t rows       = argc > 2 ? atoll(argv[2]) : 10'000'000;
  int64_t batch      = argc > 3 ? atoll(argv[3]) : 8192;
  int32_t date_limit = argc > 4 ? atoi(argv[4]) : poc::DEFAULT_DATE_LIMIT;

  auto opts = CXLSharedSegmentDefaultOptions();
  opts.num_hosts = n_hosts;
  opts.mem.alloc = CXLAllocVariant::Bump;
  opts.mem.size_cl = (1ULL << 32) / 64;
  CXLSharedSegment segment(opts);

  const bool is_consumer = !segment.is_leader();

  CXLMemoryPool pool(&segment);
  const int64_t num_batches = (rows + batch - 1) / batch;

  double t_scan = 0, t_filter = 0, t_share = 0, t_ctrl = 0, t_recon = 0,
         t_agg = 0, t_drain = 0;
  int64_t ctrl_bytes = 0, n_rows = 0;
  uint64_t global_hash = 0;
  poc::Q1Result res;

  segment.barrier_all();

  if (is_consumer) {
    // shortcut: correct for 2 hosts. With >2 producers, batch broadcasts
    // also land in each other's queues; upgrade to per-peer messaging
    // before running n_hosts > 2.
    for (int src = 1; src < n_hosts; ++src) {
      for (int64_t i = 0; i < num_batches; ++i) {
        auto t = poc::clk::now();
        auto cl = segment.recv_cacheline();
        t_ctrl += poc::ms_since(t); t = poc::clk::now();

        auto b = cxl_batch::from_shared(cl.d[0], &segment).ValueOrDie();
        t_recon += poc::ms_since(t); t = poc::clk::now();

        poc::agg_update(*b, res);
        t_agg += poc::ms_since(t);
        ctrl_bytes += 64;
        n_rows += b->num_rows();
      }
    }
  } else {
    poc::LineitemGen gen(segment.id() - 1);
    for (int64_t i = 0; i < num_batches; ++i) {
      const int64_t n =
          (i == num_batches - 1) ? (rows - i * batch) : batch;  // tail batch

      auto t = poc::clk::now();
      auto b = gen.next(n, &pool).ValueOrDie();  // straight onto CXL
      t_scan += poc::ms_since(t); t = poc::clk::now();

      auto f = poc::filter_q1(*b, date_limit, &pool).ValueOrDie();
      t_filter += poc::ms_since(t); t = poc::clk::now();

      auto off = cxl_batch::share(f, &segment, &pool);  // flush + offset table
      t_share += poc::ms_since(t); t = poc::clk::now();

      Cacheline msg{.d = {off, 0, 0, 0, 0, 0, 0, 0}};
      segment.broadcast_cacheline(&msg);
      t_share += poc::ms_since(t);  // broadcast cost belongs to share side
      ctrl_bytes += 64;
      n_rows += f->num_rows();
    }
  }

  // ---- handshake: drain barrier + hash exchange --------------------
  if (is_consumer) {
    global_hash = poc::result_hash(res);
    Cacheline done{.d = {DONE_MAGIC, global_hash, uint64_t(n_rows), 0, 0, 0, 0, 0}};
    segment.broadcast_cacheline(&done);
  } else {
    auto t = poc::clk::now();
    auto cl = segment.recv_cacheline();
    t_drain = poc::ms_since(t);
    if (cl.d[0] != DONE_MAGIC) {
      fprintf(stderr, "handshake: bad magic 0x%lx (queue desync?)\n",
              (unsigned long)cl.d[0]);
      return 1;
    }
    global_hash = cl.d[1];
  }

  printf("engine,rank,phase,ms,bytes\n");
  poc::csv({"cxl", segment.idx(), "scan_cxl", t_scan, 0});
  poc::csv({"cxl", segment.idx(), "filter_cxl", t_filter, 0});
  poc::csv({"cxl", segment.idx(), "share_flush", t_share, 0});
  poc::csv({"cxl", segment.idx(), "control_msg", t_ctrl, ctrl_bytes});
  poc::csv({"cxl", segment.idx(), "drain_wait", t_drain, 64});
  poc::csv({"cxl", segment.idx(), "reconstruct_zc", t_recon, 0});
  poc::csv({"cxl", segment.idx(), "aggregate", t_agg, 0});
  poc::csv({"cxl", segment.idx(), "filtered_rows", 0, n_rows});
  printf("GLOBAL_HASH %016lx\n", (unsigned long)global_hash);

  if (is_consumer) {
    poc::print_result(res);
    printf("RESULT_HASH %016lx\n", (unsigned long)global_hash);
  }
  return 0;
}
