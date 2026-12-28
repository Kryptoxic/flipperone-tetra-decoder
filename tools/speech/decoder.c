/* SPDX-License-Identifier: AGPL-3.0-or-later
 *
 * Runs ETSI's TETRA speech decoder for the app, which starts one of these for each call.
 *
 * This file holds nothing of ETSI's. build.sh joins it with the source that ETSI offers for download with
 * EN 300 395-2, on the machine of whoever wants to hear speech.
 *
 * Protocol: it says "tetra-speech 1" and a newline. Then, for every 138 bytes, it gives 480. In: 0 for a good frame
 * or 1 for a bad one, and 137 bits, one in each byte. Out: 240 samples at 8 kHz, 16 bits, low byte first.
 */
#include <stdio.h>
#include <string.h>

#include "source.h"

#define BITS 138
#define PARAMETERS 24
#define SAMPLES 240

/* What the self-test has to give. A compiler that takes the arithmetic of 1995 differently is found out. */
#define EXPECTED 0xed9c5518u

static void decode(const unsigned char in[BITS], unsigned char out[2 * SAMPLES])
{
    Word16 serial[BITS], parameters[PARAMETERS], speech[SAMPLES];
    int i;

    for (i = 0; i < BITS; i++)
        serial[i] = in[i] & 1;
    Bits2prm_Tetra(serial, parameters);
    Decod_Tetra(parameters, speech);
    Post_Process(speech, (Word16)SAMPLES);
    for (i = 0; i < SAMPLES; i++) {
        out[2 * i] = speech[i] & 255;
        out[2 * i + 1] = speech[i] >> 8 & 255;
    }
}

static int self_test(void)
{
    unsigned char in[BITS], out[2 * SAMPLES];
    unsigned int noise = 1, sum = 2166136261u;
    int frame, i;

    for (frame = 0; frame < 1000; frame++) {
        for (i = 0; i < BITS; i++) {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            in[i] = noise >> 16 & 1;
        }
        in[0] = frame % 10 == 9;
        decode(in, out);
        for (i = 0; i < 2 * SAMPLES; i++)
            sum = (sum ^ out[i]) * 16777619u;
    }
    if (sizeof(Word16) == 2 && sizeof(Word32) == 4 && sum == EXPECTED) {
        puts("the speech decoder works");
        return 0;
    }
    printf("the speech decoder is not built right: %08x\n", sum);
    return 1;
}

int main(int count, char **arguments)
{
    unsigned char in[BITS], out[2 * SAMPLES];

    Init_Decod_Tetra();
    if (count > 1 && strcmp(arguments[1], "--self-test") == 0)
        return self_test();
    puts("tetra-speech 1");
    fflush(stdout);
    while (fread(in, 1, BITS, stdin) == BITS) {
        decode(in, out);
        if (fwrite(out, 1, sizeof out, stdout) != sizeof out || fflush(stdout) != 0)
            return 1;
    }
    return 0;
}
