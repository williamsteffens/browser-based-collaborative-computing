// $WASI_SDK/bin/clang++ --target=wasm32 -O3 -nostdlib -fno-exceptions -fno-rtti -Wl,--no-entry -o apps/client/examples/bytecode/raytracer.wasm apps/client/examples/bytecode/raytracer.cpp
#include <stdint.h>
#include <cstdio>

namespace {

struct Vec3 {
    double x, y, z;
};

Vec3 operator+(Vec3 a, Vec3 b) { return {a.x + b.x, a.y + b.y, a.z + b.z}; }
Vec3 operator-(Vec3 a, Vec3 b) { return {a.x - b.x, a.y - b.y, a.z - b.z}; }
Vec3 operator*(Vec3 a, Vec3 b) { return {a.x * b.x, a.y * b.y, a.z * b.z}; }
Vec3 operator*(Vec3 v, double s) { return {v.x * s, v.y * s, v.z * s}; }
double dot(Vec3 a, Vec3 b) { return a.x * b.x + a.y * b.y + a.z * b.z; }
Vec3 cross(Vec3 a, Vec3 b) {
    return {a.y * b.z - a.z * b.y, a.z * b.x - a.x * b.z, a.x * b.y - a.y * b.x};
}
Vec3 normalize(Vec3 v) { return v * (1.0 / __builtin_sqrt(dot(v, v))); }
Vec3 reflect(Vec3 v, Vec3 normal) { return v - normal * (2.0 * dot(v, normal)); }

struct Scene {
    uint32_t image_width, image_height;
    uint32_t tile_x, tile_y, tile_width, tile_height;
    uint32_t samples_per_axis;  // anti-aliasing: n x n rays per pixel
    uint32_t max_bounces;       // reflection depth
    Vec3 camera_position;
    Vec3 camera_target;
    double fov_scale;           // tan(vertical field of view / 2)
    Vec3 light_direction;       // toward the light
    uint32_t sphere_count;
    uint32_t reserved;
};

struct Sphere {
    Vec3 center;
    double radius;
    Vec3 color;           // linear RGB in [0, 1]
    double reflectivity;  // 0 matte, 1 mirror
    double checker_size;  // > 0 darkens alternate squares in the xz plane
};

// The client packs these layouts byte for byte.
static_assert(sizeof(Scene) == 120);
static_assert(sizeof(Sphere) == 72);

constexpr uint32_t kMaxSpheres = 1024;
constexpr uint32_t kMaxTileWidth = 4096;
constexpr double kEpsilon = 1e-6;

struct Payload {
    Scene scene;
    Sphere spheres[kMaxSpheres];
};

Payload payload;
uint8_t row[kMaxTileWidth * 3];
Vec3 light;

struct Hit {
    double distance;
    const Sphere *sphere;
};

Hit intersect(Vec3 origin, Vec3 direction) {
    Hit nearest{1e300, nullptr};
    for (uint32_t i = 0; i < payload.scene.sphere_count; ++i) {
        const Sphere &sphere = payload.spheres[i];
        Vec3 offset = origin - sphere.center;
        double b = dot(offset, direction);
        double discriminant = b * b - dot(offset, offset) + sphere.radius * sphere.radius;
        if (discriminant < 0) continue;
        double root = __builtin_sqrt(discriminant);
        double distance = -b - root > kEpsilon ? -b - root : -b + root;
        if (distance > kEpsilon && distance < nearest.distance) nearest = {distance, &sphere};
    }
    return nearest;
}

bool checkered(Vec3 point, double size) {
    double sum = __builtin_floor(point.x / size) + __builtin_floor(point.z / size);
    return sum - 2.0 * __builtin_floor(sum * 0.5) != 0.0;
}

Vec3 sky(Vec3 direction) {
    double t = 0.5 * (direction.y + 1.0);
    return Vec3{1.0, 1.0, 1.0} * (1.0 - t) + Vec3{0.45, 0.65, 1.0} * t;
}

Vec3 trace(Vec3 origin, Vec3 direction) {
    Vec3 color{0, 0, 0};
    Vec3 throughput{1, 1, 1};
    for (uint32_t bounce = 0; bounce <= payload.scene.max_bounces; ++bounce) {
        Hit hit = intersect(origin, direction);
        if (!hit.sphere) return color + throughput * sky(direction);

        const Sphere &sphere = *hit.sphere;
        Vec3 point = origin + direction * hit.distance;
        Vec3 normal = normalize(point - sphere.center);
        // Offset the origin of secondary rays so they don't hit the same surface.
        point = point + normal * 1e-4;

        Vec3 albedo = sphere.color;
        if (sphere.checker_size > 0 && checkered(point, sphere.checker_size)) {
            albedo = albedo * 0.25;
        }

        bool lit = !intersect(point, light).sphere;
        double diffuse = lit && dot(normal, light) > 0 ? dot(normal, light) : 0;
        Vec3 reflected = reflect(direction, normal);
        double highlight = lit && dot(reflected, light) > 0 ? dot(reflected, light) : 0;
        for (int i = 0; i < 6; ++i) highlight *= highlight;  // Phong exponent 64

        Vec3 surface = albedo * (0.08 + 0.92 * diffuse) + Vec3{1, 1, 1} * (0.6 * highlight);
        color = color + throughput * surface * (1.0 - sphere.reflectivity);
        throughput = throughput * sphere.reflectivity;
        if (sphere.reflectivity <= 0) break;

        origin = point;
        direction = reflected;
    }
    return color;
}

uint8_t to_byte(double channel) {
    channel = __builtin_sqrt(channel > 0 ? channel : 0);  // gamma 2
    return static_cast<uint8_t>((channel < 1 ? channel : 1) * 255.0 + 0.5);
}

bool valid(const Scene &scene) {
    return scene.image_width > 0 && scene.image_height > 0 &&
           scene.tile_x < scene.image_width && scene.tile_y < scene.image_height &&
           scene.tile_width > 0 && scene.tile_width <= kMaxTileWidth &&
           scene.tile_width <= scene.image_width - scene.tile_x &&
           scene.tile_height > 0 && scene.tile_height <= scene.image_height - scene.tile_y &&
           scene.samples_per_axis > 0 && scene.samples_per_axis <= 16 &&
           scene.max_bounces <= 16 && scene.fov_scale > 0 &&
           dot(scene.light_direction, scene.light_direction) > 0;
}

}  // namespace

extern "C" __attribute__((export_name("run"))) 
int run() 
{
    size_t length = std::fread(&payload, 1, sizeof(Payload), stdin);
    if (length < sizeof(Scene) || length > sizeof(Payload)) return 1;

    const Scene &scene = payload.scene;
    if (scene.sphere_count > kMaxSpheres ||
        length != sizeof(Scene) + scene.sphere_count * sizeof(Sphere)) {
        return 1;
    }
    if (!valid(scene)) return 2;

    light = normalize(scene.light_direction);
    Vec3 forward = normalize(scene.camera_target - scene.camera_position);
    // y is up; looking along +z, +x is to the right.
    Vec3 right = normalize(cross(Vec3{0, 1, 0}, forward));
    Vec3 up = cross(forward, right);
    double aspect = static_cast<double>(scene.image_width) / scene.image_height;
    uint32_t samples = scene.samples_per_axis;
    double weight = 1.0 / (samples * samples);

    for (uint32_t y = scene.tile_y; y < scene.tile_y + scene.tile_height; ++y) {
        for (uint32_t x = scene.tile_x; x < scene.tile_x + scene.tile_width; ++x) {
            Vec3 sum{0, 0, 0};
            for (uint32_t sy = 0; sy < samples; ++sy) {
                for (uint32_t sx = 0; sx < samples; ++sx) {
                    double u = (x + (sx + 0.5) / samples) / scene.image_width;
                    double v = (y + (sy + 0.5) / samples) / scene.image_height;
                    Vec3 direction = normalize(forward +
                                               right * ((2 * u - 1) * aspect * scene.fov_scale) +
                                               up * ((1 - 2 * v) * scene.fov_scale));
                    sum = sum + trace(scene.camera_position, direction);
                }
            }
            uint8_t *pixel = row + (x - scene.tile_x) * 3;
            pixel[0] = to_byte(sum.x * weight);
            pixel[1] = to_byte(sum.y * weight);
            pixel[2] = to_byte(sum.z * weight);
        }
        std::fwrite(row, 1, scene.tile_width * 3, stdout);
    }
    std::fflush(stdout);

    return 0;
}
