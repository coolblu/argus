// Reference timer for the 120-picture, 640x352 fixtures in compare.py.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <libavcodec/avcodec.h>
#include <libavutil/intreadwrite.h>

#define CHECK(condition) do { \
    if (!(condition)) { \
        fprintf(stderr, "ffmpeg.c:%d: %s failed\n", __LINE__, #condition); \
        return 1; \
    } \
} while (0)

enum { COUNT = 120 };

int main(int argc, char **argv) {
    CHECK(argc == 3 && (!strcmp(argv[2], "time") || !strcmp(argv[2], "pixels")));
    int emit = !strcmp(argv[2], "pixels");
    FILE *file = fopen(argv[1], "rb");
    CHECK(file);

    // Match predict's timer boundary. Both programs start with pre-split access units.
    AVPacket *packets[COUNT];
    for (int i = 0; i < COUNT; i++) {
        uint8_t header[12];
        CHECK(fread(header, 1, sizeof(header), file) == sizeof(header));
        uint32_t size = AV_RL32(header);
        CHECK(size && size <= 4194304 && AV_RL64(header + 4) == i * UINT64_C(9000));
        AVPacket *packet = packets[i] = av_packet_alloc();
        CHECK(packet && !av_new_packet(packet, (int)size));
        CHECK(fread(packet->data, 1, size, file) == size);
        packet->dts = packet->pts = 9000 * i;
        packet->duration = 9000;
    }
    CHECK(fgetc(file) == EOF && feof(file) && !fclose(file));

    struct timespec begin, end;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &begin));
    const AVCodec *codec = avcodec_find_decoder(AV_CODEC_ID_H264);
    AVCodecContext *ctx = avcodec_alloc_context3(codec);
    AVFrame *frame = av_frame_alloc();
    CHECK(codec && ctx && frame);
    ctx->thread_count = 1;
    ctx->err_recognition = AV_EF_CRCCHECK | AV_EF_EXPLODE;
    ctx->pkt_timebase = (AVRational){1, 90000};
    CHECK(!avcodec_open2(ctx, codec, NULL));

    int frames = 0;
    for (int i = 0; i <= COUNT; i++) {
        CHECK(!avcodec_send_packet(ctx, i < COUNT ? packets[i] : NULL));
        int status;
        while ((status = avcodec_receive_frame(ctx, frame)) == 0) {
            CHECK(frame->format == AV_PIX_FMT_YUV420P && frame->width == 640 && frame->height == 352);
            CHECK(frame->pts == frames * 9000 && !frame->decode_error_flags);
            if (emit) {
                for (int c = 0; c < 3; c++) {
                    int rows = frame->height >> (c != 0);
                    size_t width = frame->width >> (c != 0);
                    for (int y = 0; y < rows; y++) {
                        uint8_t *row = frame->data[c] + y * frame->linesize[c];
                        CHECK(fwrite(row, 1, width, stdout) == width);
                    }
                }
            }
            frames++;
            av_frame_unref(frame);
        }
        CHECK(status == (i < COUNT ? AVERROR(EAGAIN) : AVERROR_EOF));
    }
    av_frame_free(&frame);
    avcodec_free_context(&ctx);
    CHECK(frames == COUNT && !fflush(stdout));
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &end));
    long long ns = (end.tv_sec - begin.tv_sec) * 1000000000LL + end.tv_nsec - begin.tv_nsec;
    fprintf(stderr, "%d %lld\n", frames, ns / 1000);
    for (int i = 0; i < COUNT; i++) av_packet_free(&packets[i]);
    return 0;
}
