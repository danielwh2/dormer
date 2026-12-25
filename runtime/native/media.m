#import "host.h"
#import <AVFoundation/AVFoundation.h>
#import <VideoToolbox/VideoToolbox.h>
#import <CoreText/CoreText.h>
#import <IOSurface/IOSurface.h>
#include <sys/stat.h>

static NSURL *Input(NSString *path) {
    struct stat info;
    if (!path.isAbsolutePath || stat(path.fileSystemRepresentation,&info) || !S_ISREG(info.st_mode)) return nil;
    return [NSURL fileURLWithPath:path];
}
static CGImageSourceRef Source(NSURL *url) {
    return CGImageSourceCreateWithURL((__bridge CFURLRef)url,
        (__bridge CFDictionaryRef)@{(__bridge NSString *)kCGImageSourceShouldCache:@NO});
}
static Object ImageInfo(CGImageSourceRef source) {
    NSDictionary *p = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source,0,NULL));
    NSNumber *w = p[(__bridge NSString *)kCGImagePropertyPixelWidth];
    NSNumber *h = p[(__bridge NSString *)kCGImagePropertyPixelHeight];
    if (!w || !h) return Failure(@"Cannot probe image");
    return @{@"type":@"image", @"width":w, @"height":h, @"frames":@(CGImageSourceGetCount(source)),
        @"format":(__bridge NSString *)CGImageSourceGetType(source) ?: @"unknown"};
}
static NSData *Thumbnail(NSURL *url, NSNumber *size) {
    CGImageSourceRef source = Source(url);
    if (!source) return nil;
    Object info = ImageInfo(source);
    CGImageRef image = NULL;
    if (!info[@"error"] && [info[@"width"] doubleValue]*[info[@"height"] doubleValue] <= 100000000) {
        NSDictionary *options = @{
            (__bridge NSString *)kCGImageSourceCreateThumbnailFromImageAlways:@YES,
            (__bridge NSString *)kCGImageSourceCreateThumbnailWithTransform:@YES,
            (__bridge NSString *)kCGImageSourceThumbnailMaxPixelSize:size
        };
        image = CGImageSourceCreateThumbnailAtIndex(source,0,(__bridge CFDictionaryRef)options);
    }
    CFRelease(source);
    if (!image) return nil;
    NSMutableData *bytes = [NSMutableData data];
    CGImageDestinationRef dest = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)bytes,
        (__bridge CFStringRef)UTTypeJPEG.identifier,1,NULL);
    BOOL ok = NO;
    if (dest) {
        NSDictionary *options = @{(__bridge NSString *)kCGImageDestinationLossyCompressionQuality:@0.85};
        CGImageDestinationAddImage(dest,image,(__bridge CFDictionaryRef)options);
        ok = CGImageDestinationFinalize(dest);
        CFRelease(dest);
    }
    CGImageRelease(image);
    return ok ? bytes : nil;
}
static Object Batch(Object args) {
    NSString *directory = args[@"directory"];
    if (!directory.isAbsolutePath) return Failure(@"Expected absolute directory");
    NSArray *paths = args[@"paths"];
    NSMutableArray *outputs = [NSMutableArray array];
    for (NSUInteger i=0; i<paths.count; i++) @autoreleasepool {
        NSURL *url = Input(paths[i]);
        NSData *bytes = url ? Thumbnail(url,args[@"maxSize"] ?: @320) : nil;
        NSString *dest = [directory stringByAppendingPathComponent:[NSString stringWithFormat:@"%04lu.jpg",(unsigned long)i]];
        NSError *error = nil;
        if (!bytes || ![bytes writeToFile:dest options:NSDataWritingWithoutOverwriting error:&error]) {
            for (NSString *created in outputs) [NSFileManager.defaultManager removeItemAtPath:created error:nil];
            return Failure(error.localizedDescription ?: @"Cannot decode thumbnail");
        }
        [outputs addObject:dest];
    }
    return @{@"paths":outputs};
}

static void Label(CGContextRef context, CGFloat x, CGFloat y, NSString *text) {
    NSAttributedString *label = [[NSAttributedString alloc] initWithString:text attributes:@{
        NSFontAttributeName:[NSFont monospacedDigitSystemFontOfSize:12 weight:NSFontWeightMedium],
        NSForegroundColorAttributeName:NSColor.whiteColor}];
    CTLineRef line = CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)label);
    CGContextSetTextPosition(context,x,y);
    CTLineDraw(line,context);
    CFRelease(line);
}

// Short, unscaled H.264 seeks can decode from the preceding sync sample. Bound
// the dependency walk and fall back to the image generator for general timelines.
static CGImageRef CopyFrame(AVAsset *asset, AVAssetTrack *video, CMTime requested) {
    if (!video.canProvideSampleCursors || !CGAffineTransformIsIdentity(video.preferredTransform)) return NULL;
    AVAssetTrackSegment *segment = [video segmentForTrackTime:requested];
    if (!segment || segment.empty) return NULL;
    CMTimeMapping mapping = segment.timeMapping;
    CMTime source = CMTimeMapTimeFromRangeToRange(requested, mapping.target, mapping.source);
    if (!CMTIME_IS_NUMERIC(source)) return NULL;
    AVSampleCursor *target = [video makeSampleCursorWithPresentationTimeStamp:source];
    if (!target || CMTimeCompare(target.presentationTimeStamp,source)) return NULL;
    AVSampleCursor *cursor = [target copy];
    int dependencies = 0;
    while (!cursor.currentSampleSyncInfo.sampleIsFullSync) {
        if (++dependencies > 60 || [cursor stepInDecodeOrderByCount:-1] != -1) return NULL;
    }
    CMVideoFormatDescriptionRef format = [cursor copyCurrentSampleFormatDescription];
    if (!format) return NULL;
    VTDecompressionSessionRef decoder = NULL;
    CMVideoDimensions size = CMVideoFormatDescriptionGetDimensions(format);
    if (CMFormatDescriptionGetMediaSubType(format) == kCMVideoCodecType_H264 &&
        size.width == video.naturalSize.width && size.height == video.naturalSize.height) {
        NSDictionary *settings = @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_32BGRA)};
        VTDecompressionSessionCreate(NULL,format,NULL,(__bridge CFDictionaryRef)settings,NULL,&decoder);
    }
    CFRelease(format);
    if (!decoder) return NULL;
    AVSampleBufferGenerator *samples = [[AVSampleBufferGenerator alloc] initWithAsset:asset timebase:nil];
    __block CGImageRef pixels = NULL;
    for (int i=0; i<=dependencies; i++) @autoreleasepool {
        AVSampleBufferRequest *request = [[AVSampleBufferRequest alloc] initWithStartCursor:cursor];
        request.maxSampleCount = 1;
        CMSampleBufferRef sample = [samples createSampleBufferForRequest:request error:nil];
        if (!sample) break;
        BOOL last = i == dependencies;
        VTDecodeFrameFlags flags = last ? 0 : kVTDecodeFrame_DoNotOutputFrame | kVTDecodeFrame_EnableAsynchronousDecompression;
        OSStatus status = VTDecompressionSessionDecodeFrameWithOutputHandler(decoder,sample,flags,NULL,
            ^(OSStatus error, VTDecodeInfoFlags info, CVImageBufferRef buffer, CMTime pts, CMTime duration) {
                (void)info;
                (void)duration;
                if (last && !error && buffer && CMTimeCompare(pts,source) == 0)
                    VTCreateCGImageFromCVPixelBuffer(buffer,NULL,&pixels);
            });
        CFRelease(sample);
        if (status || last || [cursor stepInDecodeOrderByCount:1] != 1) break;
    }
    VTDecompressionSessionWaitForAsynchronousFrames(decoder);
    VTDecompressionSessionInvalidate(decoder);
    CFRelease(decoder);
    return pixels;
}

static Object Frames(AVAsset *asset, AVAssetTrack *video, Object args, CGSize display, float fps, double duration) {
    NSArray *selected = args[@"seconds"] ?: args[@"frames"];
    NSUInteger count = selected ? selected.count : [args[@"count"] ?: @12 unsignedIntegerValue];
    NSUInteger columns = MIN(count,[args[@"columns"] ?: @4 unsignedIntegerValue]);
    NSUInteger rows = (count+columns-1)/columns;
    if (args[@"frames"] && fps <= 0) return Failure(@"Missing nominal frame rate");
    double edge = [args[@"maxSize"] ?: (count == 1 ? @8192 : @320) doubleValue];
    double scale = MIN(1.0,edge/MAX(display.width,display.height));
    size_t w = MAX(1,ceil(display.width*scale)), h = MAX(1,ceil(display.height*scale));
    size_t tile = h + (count>1 ? 22 : 0);
    if (w*columns*tile*rows > 32000000) return Failure(@"Sheet exceeds 32 megapixels");
    NSMutableArray<NSValue *> *times = [NSMutableArray array];
    for (NSUInteger i=0; i<count; i++) {
        double second = selected ? [selected[i] doubleValue] : duration*(i+0.5)/count;
        if (args[@"frames"]) second /= fps;
        if (!isfinite(second) || second < 0 || second >= duration) return Failure(@"Frame outside clip");
        [times addObject:[NSValue valueWithCMTime:CMTimeMakeWithSeconds(second,600000)]];
    }
    if (count == 1 && scale == 1) {
        CMTime requested = times.firstObject.CMTimeValue;
        CGImageRef pixels = CopyFrame(asset,video,requested);
        if (pixels) {
            NSString *caption = [NSString stringWithFormat:@"%.3f s", CMTimeGetSeconds(requested)];
            Object result = PNG(pixels,args[@"output"],caption);
            CGImageRelease(pixels);
            return result;
        }
    }
    AVAssetImageGenerator *generator = [AVAssetImageGenerator assetImageGeneratorWithAsset:asset];
    generator.appliesPreferredTrackTransform = YES;
    if (scale < 1) generator.maximumSize = CGSizeMake(w,h);
    generator.requestedTimeToleranceBefore = kCMTimeZero;
    generator.requestedTimeToleranceAfter = kCMTimeZero;
    NSMutableDictionary *images = [NSMutableDictionary dictionary], *actual = [NSMutableDictionary dictionary];
    NSArray *unique = [NSOrderedSet orderedSetWithArray:times].array;
    __block NSString *failure;
    dispatch_semaphore_t finished = dispatch_semaphore_create(0);
    [generator generateCGImagesAsynchronouslyForTimes:unique completionHandler:
        ^(CMTime requested, CGImageRef image, CMTime when, AVAssetImageGeneratorResult result, NSError *error) {
            @synchronized (images) {
                if (result != AVAssetImageGeneratorSucceeded || !image) failure = error.localizedDescription ?: @"Frame unavailable";
                else {
                    NSValue *key = [NSValue valueWithCMTime:requested];
                    images[key] = (__bridge id)image;
                    actual[key] = @(CMTimeGetSeconds(when));
                }
                if (images.count == unique.count || failure) dispatch_semaphore_signal(finished);
            }
        }];
    BOOL done = dispatch_semaphore_wait(finished,dispatch_time(DISPATCH_TIME_NOW,60*NSEC_PER_SEC)) == 0;
    if (!done) {
        [generator cancelAllCGImageGeneration];
        return Problem(@"timeout",@"Frame timeout");
    }
    @synchronized (images) {
        if (failure) return Failure(failure);
    }
    CGImageRef single = (__bridge CGImageRef)images[times.firstObject];
    if (count == 1) return PNG(single,args[@"output"],[NSString stringWithFormat:@"%.3f s",[actual[times.firstObject] doubleValue]]);
    CGColorSpaceRef color = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CGContextRef context = CGBitmapContextCreate(NULL,w*columns,tile*rows,8,0,color,(CGBitmapInfo)kCGImageAlphaNoneSkipLast);
    CGColorSpaceRelease(color);
    if (!context) return Failure(@"Cannot allocate contact sheet");
    CGContextSetRGBFillColor(context,0.06,0.06,0.08,1);
    CGContextFillRect(context,CGRectMake(0,0,w*columns,tile*rows));
    NSMutableArray *labels = [NSMutableArray array];
    for (NSUInteger i=0; i<count; i++) {
        CGFloat x = i%columns*w, y = (rows-1-i/columns)*tile;
        CGImageRef image = (__bridge CGImageRef)images[times[i]];
        CGContextDrawImage(context,CGRectMake(x,y+22,w,h),image);
        NSString *label = [NSString stringWithFormat:@"%.3f s",[actual[times[i]] doubleValue]];
        Label(context,x+5,y+6,label);
        [labels addObject:label];
    }
    CGImageRef sheet = CGBitmapContextCreateImage(context);
    CGContextRelease(context);
    Object output = PNG(sheet,args[@"output"],[labels componentsJoinedByString:@", "]);
    CGImageRelease(sheet);
    return output;
}

extern IOSurfaceRef dormer_scene_take_iosurface(uint32_t handle) CF_RETURNS_RETAINED;

Object PrepareSceneFrames(Object args) {
    NSString *path = args[@"output"];
    if (!path.isAbsolutePath || [NSFileManager.defaultManager fileExistsAtPath:path])
        return Failure(@"Expected new absolute output path");
    NSMutableArray *buffers = [NSMutableArray array];
    size_t width = 0, height = 0;
    for (NSNumber *handle in args[@"iosurfaceIds"]) {
        IOSurfaceRef surface = dormer_scene_take_iosurface(handle.unsignedIntValue);
        if (!surface) return Problem(@"unknown_surface", @"Expired or consumed Scene surface");
        CVPixelBufferRef buffer = NULL;
        CVReturn status = CVPixelBufferCreateWithIOSurface(NULL,surface,NULL,&buffer);
        CFRelease(surface);
        if (status || !buffer) return Failure(@"Cannot wrap Scene surface");
        [buffers addObject:CFBridgingRelease(buffer)];
        if (!width) {
            width = CVPixelBufferGetWidth(buffer);
            height = CVPixelBufferGetHeight(buffer);
        }
        if (CVPixelBufferGetWidth(buffer) != width || CVPixelBufferGetHeight(buffer) != height ||
            CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_32BGRA)
            return Failure(@"Expected matching BGRA surfaces");
    }
    if (!buffers.count) return Failure(@"Missing Scene surfaces");
    NSMutableDictionary *prepared = [args mutableCopy];
    prepared[@"pixelBuffers"] = buffers;
    return prepared;
}

static NSDictionary *VideoSettings(Object args, CGSize size) {
    BOOL hevc = [args[@"codec"] isEqual:@"hevc"];
    NSMutableDictionary *compression = [@{AVVideoAverageBitRateKey:args[@"bitrate"] ?: @6000000} mutableCopy];
    if ([args[@"preferSpeed"] ?: @YES boolValue]) {
        compression[(__bridge NSString *)kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality] = @YES;
    }
    return @{AVVideoCodecKey:hevc ? AVVideoCodecTypeHEVC : AVVideoCodecTypeH264,
          AVVideoWidthKey:@(size.width), AVVideoHeightKey:@(size.height),
          AVVideoCompressionPropertiesKey:compression,
          AVVideoEncoderSpecificationKey:@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES}};
}

static NSString *FinishVideo(AVAssetWriter *writer) {
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    [writer finishWritingWithCompletionHandler:^{ dispatch_semaphore_signal(done); }];
    if (dispatch_semaphore_wait(done,dispatch_time(DISPATCH_TIME_NOW,60*NSEC_PER_SEC))) {
        [writer cancelWriting];
        return @"Finalization timeout";
    }
    if (writer.status != AVAssetWriterStatusCompleted) return writer.error.localizedDescription ?: @"Transcode failed";
    return nil;
}

extern bool dormer_scene_record_begin(const uint8_t *, size_t, uint32_t, uint32_t);
extern IOSurfaceRef dormer_scene_record_next(void) CF_RETURNS_RETAINED;
extern void dormer_scene_record_end(void);
extern void dormer_scene_last_error(uint8_t *, size_t, size_t *);

static NSString *RecordingError(void) {
    uint8_t bytes[1024];
    size_t length = 0;
    dormer_scene_last_error(bytes,sizeof bytes,&length);
    return length ? Text(bytes,MIN(length,sizeof bytes)) ?: @"Scene capture failed" : @"Scene capture failed";
}

// Streaming encodes run on the serial media queue. Only one frame at a time
// visits the Scene thread, so waiting for the hardware never holds that thread.
static Object OnSceneThread(Object (^operation)(void)) {
    if (!Streaming()) return operation();
    NSCAssert(!NSThread.isMainThread, @"Expected the media queue");
    dispatch_semaphore_t finished = dispatch_semaphore_create(0);
    __block Object reply;
    dispatch_async(dispatch_get_main_queue(), ^{
        SceneSubmit(operation, ^(Object value) {
            reply = value;
            dispatch_semaphore_signal(finished);
        });
    });
    // Keep the owner and request alive until the bounded Scene operation has
    // completed. Abandoning queued work would leave a recording in flight.
    dispatch_semaphore_wait(finished, DISPATCH_TIME_FOREVER);
    return reply;
}

static Object NextSceneBuffer(void) {
    IOSurfaceRef surface = dormer_scene_record_next();
    if (!surface) return Failure(RecordingError());
    CVPixelBufferRef buffer = NULL;
    CVReturn status = CVPixelBufferCreateWithIOSurface(NULL,surface,NULL,&buffer);
    CFRelease(surface);
    if (status || !buffer) return Failure(@"Cannot wrap recording surface");
    return @{@"buffer":CFBridgingRelease(buffer)};
}

static NSString *EncodeScene(Object args, NSURL *temporary) {
    NSArray *buffers = args[@"pixelBuffers"];
    NSUInteger count = buffers ? buffers.count : [args[@"frameCount"] unsignedIntegerValue];
    Object initial = buffers ? nil : OnSceneThread(^Object {return NextSceneBuffer();});
    if (initial[@"error"]) return initial[@"error"];
    id firstBuffer = buffers ? buffers.firstObject : initial[@"buffer"];
    CVPixelBufferRef first = (__bridge CVPixelBufferRef)firstBuffer;
    CGSize size = CGSizeMake(CVPixelBufferGetWidth(first),CVPixelBufferGetHeight(first));
    int fps = [args[@"fps"] ?: @60 intValue];
    NSError *error = nil;
    AVAssetWriter *writer = [[AVAssetWriter alloc] initWithURL:temporary fileType:AVFileTypeMPEG4 error:&error];
    if (!writer) return error.localizedDescription ?: @"Cannot create writer";
    AVAssetWriterInput *sink = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo
                                                               outputSettings:VideoSettings(args,size)];
    if (![writer canAddInput:sink]) return @"Unsupported Scene encoder settings";
    [writer addInput:sink];
    AVAssetWriterInputPixelBufferAdaptor *adaptor =
        [AVAssetWriterInputPixelBufferAdaptor assetWriterInputPixelBufferAdaptorWithAssetWriterInput:sink
                                                                         sourcePixelBufferAttributes:nil];
    if (![writer startWriting]) return writer.error.localizedDescription ?: @"Cannot start Scene encoder";
    [writer startSessionAtSourceTime:kCMTimeZero];
    double deadline = NSProcessInfo.processInfo.systemUptime + 60;
    for (NSUInteger i = 0; i < count; i++) @autoreleasepool {
        while (!sink.readyForMoreMediaData) {
            if (writer.status != AVAssetWriterStatusWriting || NSProcessInfo.processInfo.systemUptime > deadline) {
                [writer cancelWriting];
                return writer.error.localizedDescription ?: @"Scene encoder stalled";
            }
            [NSThread sleepForTimeInterval:0.001];
        }
        Object next = (i > 0 && !buffers) ? OnSceneThread(^Object {return NextSceneBuffer();}) : nil;
        if (next[@"error"]) {
            [writer cancelWriting];
            return next[@"error"];
        }
        id current = i == 0 ? firstBuffer : (buffers ? buffers[i] : next[@"buffer"]);
        if (![adaptor appendPixelBuffer:(__bridge CVPixelBufferRef)current withPresentationTime:CMTimeMake(i,fps)]) {
            [writer cancelWriting];
            return writer.error.localizedDescription ?: @"Scene encoder rejected frame";
        }
        deadline = NSProcessInfo.processInfo.systemUptime + 60;
    }
    [writer endSessionAtSourceTime:CMTimeMake(count,fps)];
    [sink markAsFinished];
    return FinishVideo(writer);
}

// Keep both tracks moving. A full writer input can require samples from the other
// track before it becomes ready again. Only one decoded sample is held per append.
static NSString *Encode(AVAsset *asset, AVAssetTrack *video, AVAssetTrack *audio, Object args, NSURL *temporary) {
    NSError *error = nil;
    AVAssetReader *reader = [[AVAssetReader alloc] initWithAsset:asset error:&error];
    if (!reader) return error.localizedDescription ?: @"Cannot read asset";
    AVAssetWriter *writer = [[AVAssetWriter alloc] initWithURL:temporary fileType:AVFileTypeMPEG4 error:&error];
    if (!writer) return error.localizedDescription ?: @"Cannot create writer";
    NSArray *tracks = audio ? @[video,audio] : @[video];
    NSDictionary *decode[] = {
        @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)},
        @{AVFormatIDKey:@(kAudioFormatLinearPCM)}
    };
    NSDictionary *encode[] = {
        VideoSettings(args,video.naturalSize),
        @{AVFormatIDKey:@(kAudioFormatMPEG4AAC),AVNumberOfChannelsKey:@2,AVSampleRateKey:@48000,AVEncoderBitRateKey:@128000}
    };
    NSMutableArray<AVAssetReaderTrackOutput *> *sources = [NSMutableArray array];
    NSMutableArray<AVAssetWriterInput *> *sinks = [NSMutableArray array];
    for (NSUInteger i=0; i<tracks.count; i++) {
        AVAssetTrack *track = tracks[i];
        AVAssetReaderTrackOutput *source = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track outputSettings:decode[i]];
        source.alwaysCopiesSampleData = NO;
        AVAssetWriterInput *sink = [AVAssetWriterInput assetWriterInputWithMediaType:track.mediaType outputSettings:encode[i]];
        if (!i) sink.transform = video.preferredTransform;
        if (![reader canAddOutput:source] || ![writer canAddInput:sink]) return @"Unsupported media settings";
        [reader addOutput:source];
        [writer addInput:sink];
        [sources addObject:source];
        [sinks addObject:sink];
    }
    if (![reader startReading] || ![writer startWriting]) return reader.error.localizedDescription ?: writer.error.localizedDescription ?: @"Could not start encoder";
    [writer startSessionAtSourceTime:kCMTimeZero];
    BOOL finished[2] = {NO, !audio};
    double lastProgress = NSProcessInfo.processInfo.systemUptime;
    while (!finished[0] || !finished[1]) @autoreleasepool {
        BOOL progress = NO;
        for (NSUInteger i=0; i<tracks.count; i++) {
            if (finished[i] || !sinks[i].readyForMoreMediaData) continue;
            CMSampleBufferRef sample = [sources[i] copyNextSampleBuffer];
            if (!sample) {
                finished[i] = YES;
                [sinks[i] markAsFinished];
            } else {
                BOOL accepted = [sinks[i] appendSampleBuffer:sample];
                CFRelease(sample);
                if (!accepted) {
                    [reader cancelReading];
                    [writer cancelWriting];
                    return writer.error.localizedDescription ?: @"Encoder rejected sample";
                }
            }
            progress = YES;
        }
        double now = NSProcessInfo.processInfo.systemUptime;
        if (reader.status == AVAssetReaderStatusFailed || writer.status == AVAssetWriterStatusFailed || now-lastProgress > 60) {
            NSString *reason = reader.error.localizedDescription ?: writer.error.localizedDescription ?: @"Encoder stalled";
            [reader cancelReading];
            [writer cancelWriting];
            return reason;
        }
        if (progress) lastProgress = now;
        else CFRunLoopRunInMode(kCFRunLoopDefaultMode,0.0001,true);
    }
    return FinishVideo(writer);
}

static Object Transcode(AVAsset *asset, AVAssetTrack *track, AVAssetTrack *audio, Object args) {
    NSString *path = args[@"output"];
    if (!path.isAbsolutePath || [NSFileManager.defaultManager fileExistsAtPath:path]) return Failure(@"Expected new absolute output path");
    NSString *name = [NSUUID.UUID.UUIDString stringByAppendingPathExtension:@"mp4"];
    NSURL *temp = [NSURL fileURLWithPath:[path.stringByDeletingLastPathComponent stringByAppendingPathComponent:name]];
    @try {
        NSString *error;
        if (args[@"sceneTabId"]) {
            NSData *key = [args[@"sceneTabId"] dataUsingEncoding:NSUTF8StringEncoding];
            Object opened = OnSceneThread(^Object {
                if (!dormer_scene_record_begin(key.bytes,key.length,[args[@"fps"] ?: @60 unsignedIntValue],
                                               [args[@"frameCount"] unsignedIntValue]))
                    return Failure(RecordingError());
                return @{};
            });
            if (opened[@"error"]) return opened;
            @try { error = EncodeScene(args,temp); }
            @finally { OnSceneThread(^Object { dormer_scene_record_end(); return @{}; }); }
        } else {
            error = args[@"pixelBuffers"] ? EncodeScene(args,temp) : Encode(asset,track,audio,args,temp);
        }
        if (error) return Failure(error);
        if (link(temp.fileSystemRepresentation,path.fileSystemRepresentation)) return Failure(@"Cannot publish completed video");
        NSMutableDictionary *result = [@{@"output":path, @"codec":args[@"codec"], @"hardware":@YES} mutableCopy];
        if (args[@"sceneTabId"]) result[@"frames"] = args[@"frameCount"];
        if (args[@"pixelBuffers"]) result[@"frames"] = @([args[@"pixelBuffers"] count]);
        return result;
    } @finally { [NSFileManager.defaultManager removeItemAtURL:temp error:nil]; }
}

Object MediaCall(NSString *name, Object args) {
    if (args[@"pixelBuffers"] || args[@"sceneTabId"]) return Transcode(nil,nil,nil,args);
    if ([name isEqual:@"image_thumbnails"]) return Batch(args);
    NSURL *url = Input(args[@"path"]);
    if (!url) return Failure(@"Expected an absolute regular file path");
    if ([name isEqual:@"media_probe"]) {
        CGImageSourceRef image = Source(url);
        if (image) {
            Object info = ImageInfo(image);
            CFRelease(image);
            if (!info[@"error"]) return info;
        }
    }
    if ([name isEqual:@"film_frames"] || [name isEqual:@"media_transcode"]) {
        // Initialize the decoder registry while AVFoundation reads the track table.
        static dispatch_once_t once;
        dispatch_once(&once, ^{
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0), ^{
                (void)VTIsHardwareDecodeSupported(kCMVideoCodecType_H264);
            });
        });
    }
    AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:@{AVURLAssetPreferPreciseDurationAndTimingKey:@YES}];
    __block NSArray *videos, *audio;
    dispatch_group_t group = dispatch_group_create();
    dispatch_group_enter(group);
    [asset loadTracksWithMediaType:AVMediaTypeVideo completionHandler:^(NSArray *tracks, NSError *error) {
        (void)error;
        videos = tracks;
        dispatch_group_leave(group);
    }];
    dispatch_group_enter(group);
    [asset loadTracksWithMediaType:AVMediaTypeAudio completionHandler:^(NSArray *tracks, NSError *error) {
        (void)error;
        audio = tracks;
        dispatch_group_leave(group);
    }];
    if (dispatch_group_wait(group,dispatch_time(DISPATCH_TIME_NOW,15*NSEC_PER_SEC))) return Failure(@"Track load timeout");
    if (!audio || !videos) return Failure(@"Cannot load tracks");
    AVAssetTrack *video = videos.firstObject;
    if (!video || asset.hasProtectedContent) return Failure(@"Missing or protected video track");
    double duration = CMTimeGetSeconds(asset.duration);
    CGSize size = CGSizeApplyAffineTransform(video.naturalSize,video.preferredTransform);
    size.width = fabs(size.width);
    size.height = fabs(size.height);
    if (!(duration>0 && isfinite(duration) && size.width>=1 && size.height>=1 && size.width*size.height<=100000000))
        return Failure(@"Invalid or oversized video");
    if ([name isEqual:@"film_frames"]) return Frames(asset,video,args,size,video.nominalFrameRate,duration);
    if ([name isEqual:@"media_transcode"]) return Transcode(asset,video,audio.firstObject,args);
    CMFormatDescriptionRef format = (__bridge CMFormatDescriptionRef)video.formatDescriptions.firstObject;
    FourCharCode code = format ? CFSwapInt32HostToBig(CMFormatDescriptionGetMediaSubType(format)) : 0;
    return @{@"type":@"video", @"width":@(size.width), @"height":@(size.height), @"duration":@(duration),
        @"fps":@(video.nominalFrameRate), @"codec":Text(&code,4) ?: @"unknown",
        @"audioTracks":@(audio.count)};
}
