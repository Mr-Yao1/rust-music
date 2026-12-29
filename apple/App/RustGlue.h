#pragma once
char *rm_call(const char *request);
void rm_free(char *result);

#include <stdint.h>
void *rm_pcm_open(uint64_t id, uint32_t *rate, uint32_t *channels);
int32_t rm_pcm_read(void *handle, float *samples, uint32_t frames);
void rm_pcm_close(void *handle);
