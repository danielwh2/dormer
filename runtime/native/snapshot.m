#import "host.h"
#import <zlib.h>

// A PNG has one zlib stream. Each worker starts with an empty dictionary and
// ends on a byte boundary, so the raw deflate blocks can be joined in row order.
enum { StripCount = 8, MaxPixels = 3840 * 2160 };
typedef struct {
    uint8_t *bytes;
    uInt size;
    uInt inputSize;
    uLong checksum;
} Strip;

static void CompressRows(Strip *strip, uint8_t *raw, uInt capacity, const uint8_t *src,
                         size_t stride, size_t width, size_t rows, BOOL last, BOOL bgra, BOOL video) {
    uint8_t *out = raw;
    for (size_t y = 0; y < rows; y++, src += stride) {
        // None keeps flat interface pixels repetitive. Up suits video: smaller and faster there.
        const uint8_t *up = video && y ? src - stride : NULL;
        *out++ = up ? 2 : 0;
        for (size_t x = 0; x < width * 4; x += 4) {
            if (src[x + 3] != 255) return; // Let ImageIO handle premultiplied alpha.
            size_t r = x + (bgra ? 2 : 0), g = x + 1, b = x + (bgra ? 0 : 2);
            *out++ = up ? src[r] - up[r] : src[r];
            *out++ = up ? src[g] - up[g] : src[g];
            *out++ = up ? src[b] - up[b] : src[b];
        }
    }
    strip->inputSize = (uInt)(out - raw);
    strip->checksum = adler32(1, raw, strip->inputSize);
    z_stream stream = {0};
    if (deflateInit2(&stream, Z_BEST_SPEED, Z_DEFLATED, -15, 8, Z_DEFAULT_STRATEGY) != Z_OK) return;
    stream.next_in = raw;
    stream.avail_in = strip->inputSize;
    stream.next_out = strip->bytes;
    stream.avail_out = capacity;
    int status = deflate(&stream, last ? Z_FINISH : Z_SYNC_FLUSH);
    if (status == (last ? Z_STREAM_END : Z_OK) && !stream.avail_in && stream.avail_out)
        strip->size = (uInt)stream.total_out;
    deflateEnd(&stream);
}

static void AppendWord(NSMutableData *data, uint32_t word) {
    uint32_t be = CFSwapInt32HostToBig(word);
    [data appendBytes:&be length:4];
}

static void Chunk(NSMutableData *data, const char *type, const void *payload, uInt length) {
    AppendWord(data, length);
    [data appendBytes:type length:4];
    uLong crc = crc32(0, (const Bytef *)type, 4);
    if (length) {
        [data appendBytes:payload length:length];
        crc = crc32(crc, payload, length);
    }
    AppendWord(data, (uint32_t)crc);
}

// Name the profile and deflate it, as PNG requires for anything other than plain sRGB.
static BOOL AppendProfile(NSMutableData *data, NSData *profile) {
    uLongf size = compressBound(profile.length);
    NSMutableData *chunk = [NSMutableData dataWithLength:5 + size];
    memcpy(chunk.mutableBytes, "ICC\0\0", 5);
    if (compress((Bytef *)chunk.mutableBytes + 5, &size, profile.bytes, profile.length) != Z_OK) return NO;
    Chunk(data, "iCCP", chunk.bytes, (uInt)(5 + size));
    return YES;
}

static NSData *Assemble(const Strip *parts, uint32_t width, uint32_t height, NSData *profile) {
    NSUInteger capacity = 256;
    for (int i = 0; i < StripCount; i++) {
        if (!parts[i].size) return nil;
        capacity += parts[i].size;
    }
    NSMutableData *data = [NSMutableData dataWithCapacity:capacity];
    [data appendBytes:"\x89PNG\r\n\x1a\n" length:8];
    uint8_t header[13] = {0};
    uint32_t dimensions[] = {CFSwapInt32HostToBig(width), CFSwapInt32HostToBig(height)};
    memcpy(header, dimensions, sizeof dimensions);
    header[8] = 8;
    header[9] = 2; // Truecolor RGB
    Chunk(data, "IHDR", header, sizeof header);
    if (!profile) Chunk(data, "sRGB", "\x00", 1);
    else if (!AppendProfile(data, profile)) return nil;
    Chunk(data, "IDAT", "\x78\x01", 2); // zlib header for fast deflate
    uLong checksum = 1;
    for (int i = 0; i < StripCount; i++) {
        Chunk(data, "IDAT", parts[i].bytes, parts[i].size);
        checksum = adler32_combine(checksum, parts[i].checksum, parts[i].inputSize);
    }
    uint32_t trailer = CFSwapInt32HostToBig((uint32_t)checksum);
    Chunk(data, "IDAT", &trailer, 4);
    Chunk(data, "IEND", NULL, 0);
    return data;
}

static NSData *EncodeRows(const uint8_t *pixels, size_t width, size_t height, size_t stride, BOOL bgra,
                          BOOL video, NSData *profile) {
    size_t rawSize = (1 + 3 * width) * ((height + StripCount - 1) / StripCount);
    uInt capacity = (uInt)compressBound(rawSize) + 16; // Space for a sync flush
    // Use a single allocation so worker heaps don't retain whole strips.
    uint8_t *scratch = malloc(StripCount * (rawSize + capacity));
    Strip parts[StripCount] = {0};
    Strip *strips = parts;
    if (scratch) {
        dispatch_apply(StripCount, DISPATCH_APPLY_AUTO, ^(size_t i) {
            size_t y = height * i / StripCount;
            size_t end = height * (i + 1) / StripCount;
            uint8_t *raw = scratch + i * (rawSize + capacity);
            strips[i].bytes = raw + rawSize;
            CompressRows(&strips[i], raw, capacity, pixels + y * stride, stride, width, end - y, i + 1 == StripCount, bgra, video);
        });
    }
    @try { return Assemble(parts, (uint32_t)width, (uint32_t)height, profile); }
    @finally { free(scratch); }
}

// Rust owns the tightly packed RGBA input until this synchronous call returns.
CFDataRef DMRScenePNG(const uint8_t *pixels, size_t width, size_t height) {
    if (!width || width > 8192 || height < 64 || height > 8192 ||
        width * height < 262144 || width * height > MaxPixels) return NULL;
    @try {
        return (__bridge_retained CFDataRef)EncodeRows(pixels,width,height,width*4,NO,NO,nil);
    } @catch (NSException *exception) {
        return NULL;
    }
}

NSData *DMRSnapshotPNG(CGImageRef image, BOOL video) {
    if (!image) return nil;
    size_t width = CGImageGetWidth(image), height = CGImageGetHeight(image);
    size_t stride = CGImageGetBytesPerRow(image);
    CGBitmapInfo layout = CGImageGetBitmapInfo(image);
    // Bound scratch space and keep small images on ImageIO. Only consume uncompressed,
    // little-endian BGRA directly: WebKit surfaces, decoded video and contact sheets.
    if (!width || width > 8192 || height < 64 || height > 8192 ||
        width * height < 262144 || width * height > MaxPixels ||
        stride < width * 4 || stride > width * 4 + 4096 ||
        CGImageGetBitsPerComponent(image) != 8 || CGImageGetBitsPerPixel(image) != 32 ||
        (layout != (kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaPremultipliedFirst) &&
         layout != (kCGBitmapByteOrder32Little | (CGBitmapInfo)kCGImageAlphaNoneSkipFirst)) ||
        CGImageGetDecode(image)) return nil;
    CGColorSpaceRef space = CGImageGetColorSpace(image);
    CFStringRef name = space ? CGColorSpaceGetName(space) : NULL;
    NSData *profile = nil;
    if (!name || !CFEqual(name, kCGColorSpaceSRGB)) {
        profile = video && space && CGColorSpaceGetModel(space) == kCGColorSpaceModelRGB
            ? CFBridgingRelease(CGColorSpaceCopyICCData(space)) : nil;
        if (!profile) return nil;
    }
    CGDataProviderRef provider = CGImageGetDataProvider(image);
    CFDataRef source = provider ? CGDataProviderCopyData(provider) : NULL;
    if (!source) return nil;
    if ((size_t)CFDataGetLength(source) != stride * height) {
        CFRelease(source);
        return nil;
    }
    const uint8_t *pixels = CFDataGetBytePtr(source);
    NSData *png = EncodeRows(pixels,width,height,stride,YES,video,profile);
    CFRelease(source);
    return png;
}
