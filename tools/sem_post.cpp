#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <semaphore.h>

#define SEMAPHORE_NAME "poseidon_tasks_mutex_sem_1"

int main() {
    sem_t *sem;

    sem = sem_open(SEMAPHORE_NAME, 0);
    if (sem == SEM_FAILED) {
        fprintf(stderr,"sem_open");
        exit(EXIT_FAILURE);
    }

    if (sem_post(sem) == -1) {
        fprintf(stderr,"sem_post");
        exit(EXIT_FAILURE);
    }

    if (sem_close(sem) == -1) {
        fprintf(stderr,"sem_close");
        exit(EXIT_FAILURE);
    }

    return 0;
}