#include <stdio.h>
#include <stdlib.h>
#include <assert.h> // For assert
#include <errno.h>  // For errno
#include <pthread.h>
#include <sys/wait.h> // For waitpid
#include <unistd.h>   // For fork, getpid, sleep

#include "sqlite3.h"

#include "dispatcher_api.h"
#include "executor_api.h"
#include "scheduler_api.h"
#include "smm/allocator.h"

#define TEST_BOARD_NAME "/test_sqlite_udf"

char result_msg[] = "Job processed by executor!";
shared_mem_allocator_init_params alloc_params = {
    .path = TEST_BOARD_NAME,
    .size_bytes = 4194304, // 4MB
};
JobBoardHandle *sched_handle;

static void print_sqlite_error(const char *format, sqlite3 *db)
{
  printf(format, sqlite3_errmsg(db));
  printf("\n");
}

static void increment(sqlite3_context *context, int argc, sqlite3_value **argv)
{
  int value = sqlite3_value_int(argv[0]);

  printf("[Dispatcher] UDF called with: %i \n", value);
  assert(sched_handle != NULL);

  shm_obj_t shared_mem_obj =
      shm_malloc(&sched_handle->alloc_handle, sizeof(int));
  assert(shared_mem_obj != 0 && "Dispatcher: Malloc failed");
  void *d =
      shm_obj_ptr_data(sched_handle->alloc_handle.base_addr, shared_mem_obj);
  *((int *)d) = value;

  PostableJobTree pjt = {
      .input = shared_mem_obj,
  };
  DispatchResult dr = dispatch_job(sched_handle, &pjt);
  assert(dr.job != INVALID_SHM_OBJ && "Dispatcher: Failed to post task");
  printf("[Dispatcher] Posted task using shm_obj_t %llu.\n", dr.job);

  Job *j = shm_obj_ptr_data(sched_handle->alloc_handle.base_addr, dr.job);
  assert(j->meta.task_id != INVALID_JOB_ID && "invalid meta task id");

  int wait_result = dispatch_await(sched_handle, dr);
  assert(wait_result != LIB_SUCCESS && "Dispatcher: Failed to wait for task completion");
  // Copy the computed value
  value = *((int *)d);
  shm_free(&sched_handle->alloc_handle, shared_mem_obj);
  shm_free(&sched_handle->alloc_handle, dr.job);

  sqlite3_result_int(context, value);
}

static int run(sqlite3 *db)
{
  assert(sqlite3_create_function(db, "increment", 1, SQLITE_UTF8, NULL, &increment, NULL, NULL) == SQLITE_OK);

  sqlite3_stmt *stmt;
  assert(sqlite3_prepare_v2(db, "select increment(?1)", -1, &stmt, 0) == SQLITE_OK);

  int input = 9000;
  assert(sqlite3_bind_int64(stmt, 1, input) == SQLITE_OK);

  assert(sqlite3_step(stmt) == SQLITE_ROW);
  assert(input + 1 == sqlite3_column_int(stmt, 0));

  sqlite3_finalize(stmt);
  return 0;
}

static void *executor_proc(void *args)
{
  (void)args;

  printf("[Executor] Starting...\n");

  // Give the scheduler a moment to create the board
  sleep(1);

  JobBoardHandle exec_handle = {.alloc_params = alloc_params};
  executor_init(&exec_handle);
  assert(exec_handle.is_valid && "Executor: Failed to initialize board");

  Job *claimed_task = NULL;
  shm_obj_t o = executor_queue_await_job(&exec_handle, &claimed_task);
  assert(o != INVALID_SHM_OBJ);
  assert(claimed_task != NULL && "Executor: Failed to claim task");
  assert(atomic_load(&claimed_task->state.status) == TASK_STATUS_IN_PROGRESS &&
         "Executor: Job status not IN_PROGRESS");

  shm_obj_t job_input = job_get_input(claimed_task);
  assert(job_input != INVALID_JOB_ID && "job_input should have been set!");
  void *job_input_data_ptr =
      shm_obj_ptr_data(exec_handle.alloc_handle.base_addr, job_input);
  int input_data = *(int *)job_input_data_ptr;
  printf("[Executor] Claimed task %llu. Input: %i\n",
         (unsigned long long)claimed_task->meta.task_id, input_data);

  // Increment by 1 as expected by this test
  *(int *)job_input_data_ptr = input_data + 1;

  int finish_result =
      executor_queue_finish_job(&exec_handle, o, LIB_SUCCESS, NULL);
  assert(finish_result == LIB_SUCCESS && "Executor: Failed to finish task");

  executor_close(&exec_handle);
  printf("[Executor] Exiting.\n");
  return 0;
}

int main(int argc, char **argv)
{
  printf("--- SQLite UDF test: Starting ---\n");

  // Spawn exec
  pthread_t exec_id;
  int res = pthread_create(&exec_id, NULL, executor_proc, NULL);
  assert(res == 0 && "pthread_create failed");

  // Spawn disp
  sched_handle = malloc(sizeof(JobBoardHandle));
  sched_handle->alloc_params = alloc_params;
  scheduler_init(sched_handle, 1);
  assert(sched_handle->is_valid && "Dispatcher: Failed to initialize board");

  // Open db
  sqlite3 *db;
  int flags = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE;
  res = sqlite3_open_v2("db.sqlite", &db, flags, NULL);
  assert(res == SQLITE_OK && "sqlite3_open_v2 failed");

  // Spawn a task
  int status = run(db);
  assert(status == SQLITE_OK && "run failed");

  res = sqlite3_close_v2(db);
  assert(res == SQLITE_OK && "sqlite3_close_v2 failed");

  // Wait for the child
  res = pthread_join(exec_id, NULL);
  assert(res == SQLITE_OK && "pthread_join failed");

  printf(
      "--- SQLite UDF test: Finished ---\n ->  ☑️ "
      "\n");
  return 0;
}