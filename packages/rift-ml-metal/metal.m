// Optional macOS bridge. A call owns its feeds and has exclusive use of its graph.
// Only the initial arrays and final results cross the Rift FFI boundary.
#import <Foundation/Foundation.h>
#import <MetalPerformanceShadersGraph/MetalPerformanceShadersGraph.h>

typedef MPSGraphTensor Tensor;
typedef MPSGraphTensorData Data;

static void require(BOOL valid, NSString *reason) {
    if (!valid) [NSException raise:NSInvalidArgumentException format:@"%@", reason];
}

static Tensor *scale(MPSGraph *g, Tensor *x, double k) {
    require(isfinite((float)k), @"scale does not fit float32");
    Tensor *scalar = [g constantWithScalar:k dataType:MPSDataTypeFloat32];
    return [g multiplicationWithPrimaryTensor:x secondaryTensor:scalar name:nil];
}

static Tensor *transpose(MPSGraph *g, Tensor *x) {
    return [g transposeTensor:x dimension:0 withDimension:1 name:nil];
}

static Tensor *multiply(MPSGraph *g, Tensor *x, Tensor *y) {
    return [g matrixMultiplicationWithPrimaryTensor:x secondaryTensor:y name:nil];
}

static Tensor *mean(MPSGraph *g, Tensor *x) {
    NSArray *axes = x.shape.count == 2 ? @[@0, @1] : @[@0];
    Tensor *m = [g meanOfTensor:x axes:axes name:nil];
    return [g reshapeTensor:m withShape:@[@1] name:nil];
}

static Tensor *operation(MPSGraph *g, NSArray *row, NSDictionary<NSNumber *, Tensor *> *nodes) {
    NSString *op = row[0];
    Tensor *x = nodes[row[1]];
    if ([op isEqual:@"scale"]) return scale(g, x, [row[2] doubleValue]);
    if ([op isEqual:@"transpose"]) return transpose(g, x);
    if ([op isEqual:@"tanh"]) return [g tanhWithTensor:x name:nil];
    if ([op isEqual:@"mean"]) return mean(g, x);
    if ([op isEqual:@"center"] || [op isEqual:@"cov"]) {
        Tensor *m = [g meanOfTensor:x axes:@[@0] name:nil];
        Tensor *c = [g subtractionWithPrimaryTensor:x secondaryTensor:m name:nil];
        if ([op isEqual:@"center"]) return c;
        return scale(g, multiply(g, transpose(g, c), c), 1.0 / x.shape[0].doubleValue);
    }
    Tensor *y = nodes[row[2]];
    if ([op isEqual:@"matmul"]) return multiply(g, x, y);
    if ([op isEqual:@"add"]) return [g additionWithPrimaryTensor:x secondaryTensor:y name:nil];
    if ([op isEqual:@"mul"]) return [g multiplicationWithPrimaryTensor:x secondaryTensor:y name:nil];
    require([op isEqual:@"mse"], @"unknown tape operation");
    Tensor *diff = [g subtractionWithPrimaryTensor:x secondaryTensor:y name:nil];
    return mean(g, [g squareWithTensor:diff name:nil]);
}

static NSUInteger elements(NSArray<NSNumber *> *shape) {
    require(shape.count == 1 || shape.count == 2, @"expected a vector or matrix");
    NSUInteger count = 1;
    for (NSNumber *dim in shape) {
        NSInteger n = dim.integerValue;
        require(n > 0 && (NSUInteger)n <= INT32_MAX / count, @"empty or oversized tensor");
        count *= n;
    }
    return count;
}

static void finish(MPSCommandBuffer *commands) {
    [commands waitUntilCompleted];
    require(commands.error == nil, commands.error.localizedDescription);
}

// Metal on macOS and the Rift transfer format both use little-endian binary32.
static void validateFloats(NSData *bytes) {
    const float *p = bytes.bytes;
    for (NSUInteger i = 0; i < bytes.length / sizeof(float); i++) {
        require(isfinite(p[i]), @"Metal needs finite float32 values");
    }
}

static NSData *readback(Data *tensor) {
    require(tensor != nil && tensor.dataType == MPSDataTypeFloat32, @"missing float32 result");
    NSUInteger count = elements(tensor.shape);
    NSMutableData *bytes = [NSMutableData dataWithLength:count * sizeof(float)];
    [tensor.mpsndarray readBytes:bytes.mutableBytes strideBytes:nil];
    validateFloats(bytes);
    return bytes;
}

@interface RiftMetalPlan : NSObject {
    NSData *signature;
    double learningRate;
    id<MTLCommandQueue> queue;
    MPSGraphDevice *device;
    MPSGraph *g;
    Tensor *loss;
    NSMutableDictionary<Tensor *, NSArray *> *bindings;
    NSUInteger batchCount;
    NSMutableArray<Tensor *> *params;
    NSMutableArray<NSNumber *> *indexes;
    NSDictionary<Tensor *, Tensor *> *grad;
    NSMutableArray<Tensor *> *targets;
    NSMutableDictionary<Tensor *, Tensor *> *updates;
}
@end

@implementation RiftMetalPlan

- (instancetype)initWithGraph:(NSData *)graph rate:(double)rate {
    self = [super init];
    if (!self) return nil;
    signature = graph;
    learningRate = rate;
    NSArray *rows = [NSJSONSerialization JSONObjectWithData:graph options:0 error:nil];
    require([rows isKindOfClass:NSArray.class] && rows.count, @"invalid tape");
    id<MTLDevice> gpu = MTLCreateSystemDefaultDevice();
    queue = [gpu newCommandQueue];
    require(queue != nil, @"no Metal device or command queue");
    device = [MPSGraphDevice deviceWithMTLDevice:gpu];
    g = [MPSGraph new];
    NSMutableDictionary<NSNumber *, Tensor *> *nodes = [NSMutableDictionary dictionary];
    bindings = [NSMutableDictionary dictionary];
    batchCount = 1;
    params = [NSMutableArray array];
    indexes = [NSMutableArray array];
    for (NSUInteger i = 0; i < rows.count; i++) {
        if (rows[i] == NSNull.null) continue;
        NSArray *row = rows[i];
        NSString *op = row[0];
        if ([op isEqual:@"var"] || [op isEqual:@"const"]) {
            NSArray *shape = row[1];
            elements(shape);
            Tensor *x = [g placeholderWithShape:shape dataType:MPSDataTypeFloat32 name:nil];
            bindings[x] = row;
            NSUInteger count = [row[3] unsignedIntegerValue];
            require(count > 0, @"empty batch stream");
            if (count > 1) {
                require([op isEqual:@"const"] && (batchCount == 1 || batchCount == count),
                        @"invalid batch stream");
                batchCount = count;
            }
            if ([op isEqual:@"var"]) {
                [params addObject:x];
                [indexes addObject:@(i)];
            }
            nodes[@(i)] = x;
        } else {
            nodes[@(i)] = operation(g, row, nodes);
        }
    }
    loss = nodes[@(rows.count - 1)];
    require(params.count && elements(loss.shape) == 1, @"expected variables and a scalar loss");
    grad = [g gradientForPrimaryTensor:loss withTensors:params name:nil];
    targets = [NSMutableArray arrayWithObject:loss];
    updates = [NSMutableDictionary dictionary];
    for (Tensor *p in params) {
        require(grad[p] != nil, @"missing variable gradient");
        Tensor *delta = scale(g, grad[p], rate);
        updates[p] = [g subtractionWithPrimaryTensor:p secondaryTensor:delta name:nil];
        [targets addObject:updates[p]];
        if (![targets containsObject:grad[p]]) [targets addObject:grad[p]];
    }

    return self;
}

- (NSDictionary *)run:(const uint8_t *)inputs length:(NSUInteger)length steps:(int64_t)steps {
    NSMutableDictionary<Tensor *, Data *> *feeds = [NSMutableDictionary dictionary];
    NSMutableDictionary<Tensor *, NSArray<Data *> *> *streams = [NSMutableDictionary dictionary];
    for (Tensor *x in bindings) {
        NSArray *row = bindings[x];
        NSUInteger at = [row[2] unsignedIntegerValue];
        NSUInteger count = [row[3] unsignedIntegerValue];
        NSUInteger size = elements(x.shape) * sizeof(float);
        require(at <= length && count <= (length - at) / size, @"wrong input size");
        NSMutableArray<Data *> *batches = [NSMutableArray arrayWithCapacity:count];
        for (NSUInteger j = 0; j < count; j++) {
            NSData *bytes = [NSData dataWithBytes:inputs + at + j * size length:size];
            validateFloats(bytes);
            Data *data = [[Data alloc] initWithDevice:device data:bytes shape:x.shape dataType:MPSDataTypeFloat32];
            [batches addObject:data];
        }
        feeds[x] = batches[0];
        if (count > 1) streams[x] = batches;
    }

    // Feed device tensors directly into the next update. Running the same graph
    // once more yields loss and derivatives at the returned (post-update) weights.
    NSDictionary<Tensor *, Data *> *result = nil;
    // Submit commands to one queue in order. Encode the next group while the
    // GPU runs the previous one. Keep at most two command buffers in flight.
    MPSCommandBuffer *previous = nil;
    int64_t remaining = steps + 1;
    NSUInteger batch = 0;
    while (remaining > 0) {
        @autoreleasepool {
            MPSCommandBuffer *commands = [MPSCommandBuffer commandBufferFromCommandQueue:queue];
            int64_t count = MIN(remaining, 16);
            for (int64_t i = 0; i < count; i++) {
                // Leave the last batch in place for the final loss and gradients.
                if (batchCount > 1 && remaining > 1) {
                    for (Tensor *x in streams) feeds[x] = streams[x][batch];
                    if (++batch == batchCount) batch = 0;
                }
                result = [g encodeToCommandBuffer:commands feeds:feeds targetTensors:targets
                                targetOperations:nil executionDescriptor:nil];
                require(result != nil, @"Metal graph execution failed");
                if (--remaining > 0) {
                    for (Tensor *p in params) feeds[p] = result[updates[p]];
                }
            }
            [commands commit];
            if (previous) finish(previous);
            previous = commands;
        }
    }
    finish(previous);
    NSMutableArray *values = [NSMutableArray array];
    for (NSUInteger i = 0; i < params.count; i++) {
        Tensor *p = params[i];
        [values addObject:@[indexes[i], [readback(feeds[p]) base64EncodedStringWithOptions:0],
                                        [readback(result[grad[p]]) base64EncodedStringWithOptions:0]]];
    }
    float value;
    [readback(result[loss]) getBytes:&value length:sizeof(value)];
    return @{@"device":queue.device.name, @"loss":@(value), @"variables":values};
}

// Keep at most one idle plan. The signature covers operations, IDs, shapes,
// offsets and scales. The learning rate is a separate constant in the graph.
// A concurrent call builds its own plan. No lock is held while the GPU runs.
+ (NSDictionary *)train:(NSData *)graph rate:(double)rate steps:(int64_t)steps
                 inputs:(const uint8_t *)inputs length:(NSUInteger)length {
    static RiftMetalPlan *idle;
    RiftMetalPlan *plan = nil;
    @synchronized(self) {
        if (idle && idle->learningRate == rate && [idle->signature isEqualToData:graph]) {
            plan = idle;
            idle = nil;
        }
    }
    if (!plan) plan = [[RiftMetalPlan alloc] initWithGraph:graph rate:rate];
    NSDictionary *result = [plan run:inputs length:length steps:steps];
    @synchronized(self) {
        idle = plan;
    }
    return result;
}
@end

// Rift copies the NUL-terminated reply, then frees it with c_free.
char *rift_metal_train_f32(const char *text, const uint8_t *inputs, int64_t length,
                           int64_t steps, double rate) {
    @autoreleasepool {
        NSDictionary *reply;
        @try {
            require(steps >= 0 && steps < INT64_MAX && rate >= 0 && isfinite((float)rate),
                    @"invalid optimizer settings");
            require(inputs && length > 0, @"missing inputs");
            NSData *data = [NSData dataWithBytes:text length:strlen(text)];
            reply = [RiftMetalPlan train:data rate:rate steps:steps inputs:inputs length:(NSUInteger)length];
        } @catch (NSException *exception) {
            reply = @{@"error":exception.reason ?: @"Metal graph failure"};
        }
        NSData *json = [NSJSONSerialization dataWithJSONObject:reply options:0 error:nil];
        if (!json) return NULL;
        char *copy = malloc(json.length + 1);
        if (!copy) return NULL;
        memcpy(copy, json.bytes, json.length);
        copy[json.length] = 0;
        return copy;
    }
}
