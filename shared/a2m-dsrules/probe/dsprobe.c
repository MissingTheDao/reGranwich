/* dsprobe: asks the system's DirectSound the cases our buffer rules answer, and prints one line per question. Silent: every buffer holds zeros.
   The questions come from Microsoft's method pages and our own rule list; nothing here is taken from another implementation.
   Build: x86_64-w64-mingw32-gcc -O1 -o dsprobe.exe dsprobe.c -ldsound -ldxguid -luser32 */
#define DIRECTSOUND_VERSION 0x0500
#include <stdio.h>
#include <windows.h>
#include <mmsystem.h>
#include <dsound.h>

#define SIZE 0x4000
static IDirectSound *ds;
static WAVEFORMATEX fmt = { WAVE_FORMAT_PCM, 2, 22050, 88200, 4, 16, 0 };

static IDirectSoundBuffer *make(DWORD flags, DWORD bytes) {
    DSBUFFERDESC d = { sizeof d }; IDirectSoundBuffer *b = NULL;
    d.dwFlags = flags; d.dwBufferBytes = bytes; d.lpwfxFormat = (flags & DSBCAPS_PRIMARYBUFFER) ? NULL : &fmt;
    HRESULT r = IDirectSound_CreateSoundBuffer(ds, &d, &b, NULL);
    if (FAILED(r)) { printf("create flags %#lx: %#lx\n", flags, r); return NULL; }
    if (!(flags & DSBCAPS_PRIMARYBUFFER)) {
        void *p; DWORD n;
        if (SUCCEEDED(IDirectSoundBuffer_Lock(b, 0, bytes, &p, &n, NULL, NULL, 0))) { memset(p, 0, n); IDirectSoundBuffer_Unlock(b, p, n, NULL, 0); }
    }
    return b;
}
static DWORD status(IDirectSoundBuffer *b) { DWORD s = 0xdead; IDirectSoundBuffer_GetStatus(b, &s); return s; }
static DWORD pos(IDirectSoundBuffer *b, DWORD *w) { DWORD p = 0xdead; IDirectSoundBuffer_GetCurrentPosition(b, &p, w); return p; }
static void lock(IDirectSoundBuffer *b, const char *what, DWORD off, DWORD bytes, DWORD flags) {
    void *p1 = (void *)1, *p2 = (void *)1; DWORD n1 = 0x1111, n2 = 0x2222;
    HRESULT r = IDirectSoundBuffer_Lock(b, off, bytes, &p1, &n1, &p2, &n2, flags);
    printf("lock %s (offset %#lx, bytes %#lx, flags %lu): %#lx, first %s %#lx, second %s %#lx\n", what, off, bytes, flags, r,
           p1 == (void *)1 ? "untouched" : p1 ? "set" : "null", n1, p2 == (void *)1 ? "untouched" : p2 ? "set" : "null", n2);
    if (SUCCEEDED(r)) IDirectSoundBuffer_Unlock(b, p1, n1, p2, n2);
}

int main(void) {
    HRESULT r = DirectSoundCreate(NULL, &ds, NULL);
    if (FAILED(r)) { printf("DirectSoundCreate: %#lx (no sound device?)\n", r); return 1; }
    r = IDirectSound_SetCooperativeLevel(ds, GetDesktopWindow(), DSSCL_NORMAL); printf("cooperative level: %#lx\n", r);
    DWORD all = DSBCAPS_CTRLFREQUENCY | DSBCAPS_CTRLPAN | DSBCAPS_CTRLVOLUME | DSBCAPS_GETCURRENTPOSITION2 | DSBCAPS_GLOBALFOCUS;
    IDirectSoundBuffer *b = make(all, SIZE), *n = make(DSBCAPS_GETCURRENTPOSITION2 | DSBCAPS_GLOBALFOCUS, SIZE), *p = make(DSBCAPS_PRIMARYBUFFER, 0);
    if (!b || !n) return 1;
    DWORD w, f;

    printf("status new: %#lx\n", status(b));
    IDirectSoundBuffer_Play(b, 0, 0, DSBPLAY_LOOPING); printf("status looping: %#lx\n", status(b));
    Sleep(60); f = pos(b, &w); printf("position while playing: play %#lx write %#lx, lead %lu bytes of 88200 per second\n", f, w, (w + SIZE - f) % SIZE);
    r = IDirectSoundBuffer_Play(b, 0, 0, 0); printf("play again without looping: %#lx, status %#lx, position %#lx\n", r, status(b), pos(b, NULL));
    IDirectSoundBuffer_Play(b, 0, 0, DSBPLAY_LOOPING); Sleep(60); IDirectSoundBuffer_Stop(b);
    f = pos(b, &w); Sleep(60); printf("after stop: status %#lx, position %#lx, 60 ms later %#lx, write %#lx\n", status(b), f, pos(b, NULL), w);

    r = IDirectSoundBuffer_SetCurrentPosition(b, 0x103); printf("set position 0x103: %#lx, now %#lx\n", r, pos(b, NULL));
    r = IDirectSoundBuffer_SetCurrentPosition(b, SIZE); printf("set position = size: %#lx, now %#lx\n", r, pos(b, NULL));
    r = IDirectSoundBuffer_SetCurrentPosition(b, SIZE + 0x100); printf("set position past the size: %#lx, now %#lx\n", r, pos(b, NULL));

    IDirectSoundBuffer_SetCurrentPosition(b, 0x100); IDirectSoundBuffer_Play(b, 0, 0, 0); Sleep(600);
    f = pos(b, &w); printf("one-shot 400 ms after its end: status %#lx, position %#lx, write %#lx\n", status(b), f, w);

    DWORD fr[] = { 0, 99, 100, 100000, 100001, 200000, 200001 };
    for (int i = 0; i < 7; i++) { r = IDirectSoundBuffer_SetFrequency(b, fr[i]); f = 0; IDirectSoundBuffer_GetFrequency(b, &f); printf("frequency %lu: %#lx, now %lu\n", fr[i], r, f); }
    printf("frequency without control, in range %#lx", IDirectSoundBuffer_SetFrequency(n, 22050)); printf(", out of range %#lx\n", IDirectSoundBuffer_SetFrequency(n, 50));
    if (p) printf("frequency on the primary buffer: %#lx\n", IDirectSoundBuffer_SetFrequency(p, 22050));
    LONG pv[] = { -10001, -10000, 10000, 10001 };
    for (int i = 0; i < 4; i++) printf("pan %ld: %#lx, without control %#lx\n", pv[i], IDirectSoundBuffer_SetPan(b, pv[i]), IDirectSoundBuffer_SetPan(n, pv[i]));
    LONG vv[] = { -10001, -10000, 0, 1 };
    for (int i = 0; i < 4; i++) printf("volume %ld: %#lx, without control %#lx\n", vv[i], IDirectSoundBuffer_SetVolume(b, vv[i]), IDirectSoundBuffer_SetVolume(n, vv[i]));

    lock(b, "over the end", SIZE - 0x10, 0x20, 0);
    lock(b, "up to the end", SIZE - 0x10, 0x10, 0);
    lock(b, "offset = size", SIZE, 4, 0);
    lock(b, "offset past the size", SIZE + 4, 4, 0);
    lock(b, "more than the buffer", 0, SIZE + 1, 0);
    lock(b, "nothing", 0x10, 0, 0);
    lock(b, "from the write cursor", 0x10, 4, DSBLOCK_FROMWRITECURSOR);
    lock(b, "entire buffer from 0x800", 0x800, 4, DSBLOCK_ENTIREBUFFER);
    lock(b, "entire buffer, offset = size", SIZE, 4, DSBLOCK_ENTIREBUFFER);
    puts("done");
    return 0;
}
