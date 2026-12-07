// Path A (baseline): scan in local DRAM, exchange via Arrow IPC serialization
// over MPI. Plan: MockScan -> Filter -> Exchange -> HashAgg(rank 0).
//
// Run: mpirun -np <N> ./db-mpi [rows_per_rank] [batch_rows] [date_limit]

#include <cstdlib>

#include <mpi.h>

#include <arrow/api.h>
#include <arrow/io/memory.h>
#include <arrow/ipc/reader.h>
#include <arrow/ipc/writer.h>
#include <arrow/result.h>

#include "cxl_native_arrow/cli.hpp"

#include "lineitem.hpp"

int main(int argc, char **argv) {
  auto cfg = cxl_arrow::CXLArrowCfg::parse(argc, argv);

  MPI_Init(&argc, &argv);
  int rank = 0, size = 0;
  MPI_Comm_rank(MPI_COMM_WORLD, &rank);
  MPI_Comm_size(MPI_COMM_WORLD, &size);

  //if (size != cfg.num_hosts) {
  //  fprintf(stderr, "--hosts %d but %d MPI ranks\n", cfg.num_hosts, size);
  //  MPI_Abort(MPI_COMM_WORLD, 1);
  //}

  auto pool = arrow::default_memory_pool();
  auto schema = poc::q1_schema();
  const int64_t num_batches = (cfg.rows + cfg.batch - 1) / cfg.batch;

  double t_scan = 0, t_filter = 0, t_ser = 0, t_send = 0, t_recv = 0,
         t_deser = 0, t_agg = 0;
  int64_t bytes_net = 0, n_rows = 0;
  poc::Q1Result res;

  MPI_Barrier(MPI_COMM_WORLD);

  if (rank != 0) {
    poc::LineitemGen gen(rank);
    for (int64_t i = 0; i < num_batches; ++i) {
      const int64_t n =
          (i == num_batches - 1) ? (cfg.rows - i * cfg.batch) : cfg.batch;
      auto t = poc::clk::now();
      auto b = gen.next(n, pool).ValueOrDie();
      t_scan += poc::ms_since(t);
      t = poc::clk::now();

      auto f = poc::filter_q1(*b, cfg.date_limit, pool).ValueOrDie();
      t_filter += poc::ms_since(t);
      t = poc::clk::now();

      auto buf = arrow::ipc::SerializeRecordBatch(
                     *f, arrow::ipc::IpcWriteOptions::Defaults())
                     .ValueOrDie();

      t_ser += poc::ms_since(t);
      t = poc::clk::now();

      int64_t len = buf->size();
      // shortcut: MPI count is int, so batch payload must stay < 2 GiB;
      // upgrade to chunked sends if batch_rows ever grows that far.
      MPI_Send(&len, 1, MPI_INT64_T, 0, 1, MPI_COMM_WORLD);
      MPI_Send(const_cast<uint8_t *>(buf->data()), int(len), MPI_BYTE, 0, 2,
               MPI_COMM_WORLD);
      t_send += poc::ms_since(t);
      bytes_net += len;
      n_rows += f->num_rows();
    }
  } else {
    auto ropts = arrow::ipc::IpcReadOptions::Defaults();
    for (int src = 1; src < size; ++src) {
      for (int64_t i = 0; i < num_batches; ++i) {
        auto t = poc::clk::now();
        int64_t len = 0;
        MPI_Recv(&len, 1, MPI_INT64_T, src, 1, MPI_COMM_WORLD,
                 MPI_STATUS_IGNORE);
        auto ab = arrow::AllocateBuffer(len, pool).ValueOrDie();
        MPI_Recv(ab->mutable_data(), int(len), MPI_BYTE, src, 2, MPI_COMM_WORLD,
                 MPI_STATUS_IGNORE);
        t_recv += poc::ms_since(t);
        t = poc::clk::now();

        std::shared_ptr<arrow::Buffer> buf(std::move(ab));
        arrow::io::BufferReader rd(buf);
        auto rb = arrow::ipc::ReadRecordBatch(schema, nullptr, ropts, &rd)
                      .ValueOrDie();
        t_deser += poc::ms_since(t);
        t = poc::clk::now();

        poc::agg_update(*rb, res);
        t_agg += poc::ms_since(t);
        bytes_net += len;
        n_rows += rb->num_rows();
      }
    }
  }

  // ---- handshake: drain barrier + hash broadcast (mirrors main_cxl.cpp)
  double t_drain = 0;
  uint64_t global_hash = 0;
  if (rank == 0) {
    global_hash = poc::result_hash(res);
    for (int dst = 1; dst < size; ++dst) {
      MPI_Send(&global_hash, 1, MPI_UINT64_T, dst, 3, MPI_COMM_WORLD);
    }
  } else {
    auto t = poc::clk::now();
    MPI_Recv(&global_hash, 1, MPI_UINT64_T, 0, 3, MPI_COMM_WORLD,
             MPI_STATUS_IGNORE);
    t_drain = poc::ms_since(t);
  }

  printf("engine,rank,phase,ms,bytes\n");
  poc::csv({"mpi", rank, "scan", t_scan, 0});
  poc::csv({"mpi", rank, "filter", t_filter, 0});
  poc::csv({"mpi", rank, "ipc_serialize", t_ser, bytes_net});
  poc::csv({"mpi", rank, "net_transfer", t_send + t_recv, bytes_net});
  poc::csv({"mpi", rank, "ipc_deserialize", t_deser, 0});
  poc::csv({"mpi", rank, "aggregate", t_agg, 0});
  poc::csv({"mpi", rank, "filtered_rows", 0, n_rows});
  poc::csv({"mpi", rank, "drain_wait", t_drain, 64});

  if (rank == 0) {
    poc::print_result(res);
    printf("RESULT_HASH %016lx\n", (unsigned long)poc::result_hash(res));
  }
  MPI_Finalize();
  return 0;
}
