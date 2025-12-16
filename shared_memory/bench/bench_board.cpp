/*
===------------------------------------------===

Sources:
https://max0x7ba.github.io/atomic_queue/html/benchmarks.html
https://max0x7ba.github.io/atomic_queue/

===------------------------------------------===
*/

#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>

#include "executor_api.h"
#include "internal/job_board.h"
#include "scheduler_api.h"
#include "smm/allocator.h"

#define BENCH_BOARD_NAME "/shm_bench_board"
#define JOBS 1000000

char task_payload[] = "Hello from Scheduler!";

size_t param_jobs;
size_t param_thread_count;

FILE* log_file;
_Atomic(uint8_t) thread_id = 0;
shared_mem_allocator_init_params params = {.path = BENCH_BOARD_NAME,
                                           .size_bytes = 4194304};

static void* scheduler_func(void* args) {
  (void)args;

  uint8_t local_thread_id = atomic_fetch_add(&thread_id, 1);
  printf(
      "[%u] "
      "Scheduler\n",
      local_thread_id);

  JobBoardHandle sched_handle = {.alloc_params = params};
  scheduler_init(&sched_handle, 1);

  size_t job_counter = 0;
  shm_obj_t shared_mem_obj = INVALID_SHM_OBJ;
  while (job_counter <= param_jobs) {
    shared_mem_obj =
        shm_malloc(&sched_handle.alloc_handle, strlen(task_payload) + 1);

    void* d =
        shm_obj_ptr_data(sched_handle.alloc_handle.base_addr, shared_mem_obj);
    memcpy(d, &task_payload, strlen(task_payload) + 1);

    PostableJobTree pjt = {
        .job_id = 0,
        .input = shared_mem_obj,
        .dependant_jobs_count = 0,
        .dependant_jobs = NULL,
    };
    uint64_t task_id = scheduler_post_job_tree(&sched_handle, &pjt);

    if (scheduler_job_wait(&sched_handle, task_id) != 0) {
      printf(
          "[%u] "
          "scheduler_job_wait != 0)\n",
          local_thread_id);
      exit(1);
    }

    shm_free(&sched_handle.alloc_handle, shared_mem_obj);

    job_counter += 1;
  }

  return NULL;
}

static void* exec_func(void* args) {
  (void)args;

  // Scheduler needs a bit of time for setup
  sleep(1);

  uint8_t local_thread_id = atomic_fetch_add(&thread_id, 1);
  printf("[%u] Exec\n", local_thread_id);

  JobBoardHandle exec_handle = {.alloc_params = params};
  executor_init(&exec_handle);

  Job* claimed_task;
  size_t job_counter = 0;
  while (job_counter <= param_jobs) {
    // Get a job
    claimed_task = executor_job_wait(&exec_handle);
    if (claimed_task == NULL) {
      printf(
          "[%u] "
          "claimed_task == NULL\n",
          local_thread_id);
      exit(1);
    }

    // TODO do something with the job?

    // Complete
    if (executor_finish_job(&exec_handle, claimed_task, 0, NULL) != 0) {
      printf(
          "[%u] "
          "executor_finish_job != 0)\n",
          local_thread_id);
      exit(1);
    }

    job_counter += 1;
  }

  return NULL;
}

int main() {
  
  printf("Running board benchmark...\n\n");

  // TODO print params

  // SETUP data collection
  // -> we need jobs/s
  // -> metrics like time until job accept
  //                  time until job status return

  param_thread_count = 2;
  param_jobs = 100;  // 1000000

  // Setup a size that we map
  shm_unlink(BENCH_BOARD_NAME);
  sleep(1);

  // remove("bench_board_res.csv");
  //  log_file = fopen("bench_board_res.csv", "a");
  //  fprintf(log_file, "thread_id, shm_malloc(ns), bytes \n");

  // Start the threads
  pthread_t child_ids[param_thread_count];
  for (size_t i = 0; i < param_thread_count; i++) {
    int res = pthread_create(&child_ids[i], NULL,
                             i == 0 ? scheduler_func : exec_func, NULL);
    if (res != 0) {
      fprintf(stderr,"pthread_create failed");
      exit(1);
    }
  }

  // Wait for them to be finished
  for (size_t i = 0; i < param_thread_count; i++) {
    int res = pthread_join(child_ids[i], NULL);
    if (res != 0) {
      fprintf(stderr,"pthread_join failed");
      exit(1);
    }
  }

  // Collect and present data
  // TODO

  return 0;
}