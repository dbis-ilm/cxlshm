#ifndef DISPATCHER_API_H
#define DISPATCHER_API_H

#ifdef __cplusplus
extern "C" {
#endif

#include "internal/debug_helper.h"
#include "smm/allocator.h"
#include "internal/utils.h"

/**
 * @brief Initializes the dispatchers's connection to the named shared memory.
 *
 * @param handle Must be a valid pointer when calling this function. Will be
 * filled with data by this function. Can be used to check wether this function
 * has failed.
 * @param creator If true, forces re/creation of the shared memory data
 * structures.
 */
void dispatcher_init(MPPHandle* handle, int creator);

/**
 * @brief Allows submitting the given jobs to the submission queue.
 *
 * There is no guarantee how when these jobs might get completed
 * There is no inter job dependency
 *
 * @param handle A valid pointer to a MPPHandle.
 * @param job_tree_root A pointer list of jobs that shall be submitted for
 * execution.
 * @return The task_id of the posted root job on success, or 0 on failure.
 */
job_id_t dispatcher_submit_jobs(const MPPHandle* handle, DispatchaBatch* jobs);

/**
 * @brief Initializes the dispatchers's connection to the named shared memory.
 *
 * @param handle Must be a valid pointer when calling this function. Will be
 * filled with data by this function. Can be used to check wether this function
 * has failed.
 * @param creator If true, forces re/creation of the shared memory data
 * structures.
 */
int dispatcher_job_state(const MPPHandle* handle, job_id_t task_id);

/**
 * @brief Waits for a specific task to be finished by an executor.
 *
 * This function blocks until the task with the given `task_id` has its
 * status set to TASK_STATUS_FINISHED.
 *
 * @param handle A pointer to the initialized MPPHandle.
 * @param task_id The ID of the task to wait for.
 * @return 0 on success (task finished), -1 on error (e.g., task_id not found or
 * invalid handle).
 */
int dispatcher_job_wait(const MPPHandle* handle, int64_t task_id);

/**
 * @brief Cleans up scheduler resources and optionally unlinks the shared
 * memory.
 *
 * Unmaps the shared memory and frees the handle. If `unlink_on_close` is true,
 * and this process was the creator, it will attempt to remove the shared memory
 * object from the system.
 *
 * @param handle A pointer to the MPPHandle struct.
 * @param unlink_on_close If true, attempts to unlink the shared memory object.
 */
void dispatcher_close(MPPHandle* handle, int unlink_on_close);

#ifdef __cplusplus
}
#endif

#endif  // DISPATCHER_API_H
