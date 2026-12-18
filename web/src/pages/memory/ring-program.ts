import { NodeProgram, type ProgramInfo } from "sigma/rendering";
import type { Attributes } from "graphology-types";
import type { NodeDisplayData, RenderParams } from "sigma/types";
import { floatColor } from "sigma/utils";

// A disc with a ring, drawn by the GPU: who said a memory shows as its ring. The person's have
// one of their own colour, the agent's none, and outside content is a hollow ring.

// language=GLSL
const VERTEX = /*glsl*/ `
attribute vec4 a_id;
attribute vec4 a_color;
attribute vec4 a_ring;
attribute vec2 a_position;
attribute float a_size;
attribute float a_ringWidth;
attribute float a_angle;

uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;

varying vec4 v_color;
varying vec4 v_ring;
varying vec2 v_diffVector;
varying float v_radius;
varying float v_ringWidth;

const float bias = 255.0 / 254.0;

void main() {
  float size = a_size * u_correctionRatio / u_sizeRatio * 4.0;
  vec2 diffVector = size * vec2(cos(a_angle), sin(a_angle));
  vec2 position = a_position + diffVector;
  gl_Position = vec4((u_matrix * vec3(position, 1)).xy, 0, 1);
  v_diffVector = diffVector;
  v_radius = size / 2.0;
  v_ringWidth = a_ringWidth;
  #ifdef PICKING_MODE
  v_color = a_id;
  v_ring = a_id;
  #else
  v_color = a_color;
  v_ring = a_ring;
  #endif
  v_color.a *= bias;
  v_ring.a *= bias;
}
`;

// language=GLSL
const FRAGMENT = /*glsl*/ `
precision highp float;

varying vec4 v_color;
varying vec4 v_ring;
varying vec2 v_diffVector;
varying float v_radius;
varying float v_ringWidth;

uniform float u_correctionRatio;

const vec4 transparent = vec4(0.0, 0.0, 0.0, 0.0);

void main(void) {
  float aa = u_correctionRatio * 2.0;
  float d = length(v_diffVector);
  float dist = d - v_radius + aa;
  #ifdef PICKING_MODE
  gl_FragColor = dist > aa ? transparent : v_color;
  #else
  // At least a pixel and a half of ring when there is one, so it reads at any zoom.
  float ring = v_ringWidth > 0.0 ? max(v_radius * v_ringWidth, u_correctionRatio * 1.5) : 0.0;
  float inner = v_radius - ring;
  vec4 c = v_color;
  if (ring > 0.0) {
    float t = clamp((d - inner + aa * 0.5) / aa, 0.0, 1.0);
    c = mix(v_color, v_ring, t);
  }
  float t = 0.0;
  if (dist > aa) t = 1.0;
  else if (dist > 0.0) t = dist / aa;
  gl_FragColor = mix(c, transparent, t);
  #endif
}
`;

const { UNSIGNED_BYTE, FLOAT } = WebGLRenderingContext;
const UNIFORMS = ["u_sizeRatio", "u_correctionRatio", "u_matrix"] as const;

type RingData = NodeDisplayData & { ring?: string; ringWidth?: number };

export class NodeRingProgram<
  N extends Attributes = Attributes,
  E extends Attributes = Attributes,
  G extends Attributes = Attributes,
> extends NodeProgram<(typeof UNIFORMS)[number], N, E, G> {
  getDefinition() {
    return {
      VERTICES: 3,
      VERTEX_SHADER_SOURCE: VERTEX,
      FRAGMENT_SHADER_SOURCE: FRAGMENT,
      METHOD: WebGLRenderingContext.TRIANGLES,
      UNIFORMS,
      ATTRIBUTES: [
        { name: "a_position", size: 2, type: FLOAT },
        { name: "a_size", size: 1, type: FLOAT },
        { name: "a_color", size: 4, type: UNSIGNED_BYTE, normalized: true },
        { name: "a_ring", size: 4, type: UNSIGNED_BYTE, normalized: true },
        { name: "a_ringWidth", size: 1, type: FLOAT },
        { name: "a_id", size: 4, type: UNSIGNED_BYTE, normalized: true },
      ],
      CONSTANT_ATTRIBUTES: [{ name: "a_angle", size: 1, type: FLOAT }],
      CONSTANT_DATA: [[0], [(2 * Math.PI) / 3], [(4 * Math.PI) / 3]],
    };
  }

  processVisibleItem(nodeIndex: number, startIndex: number, data: RingData) {
    const array = this.array;
    array[startIndex++] = data.x;
    array[startIndex++] = data.y;
    array[startIndex++] = data.size;
    array[startIndex++] = floatColor(data.color);
    array[startIndex++] = floatColor(data.ring ?? data.color);
    array[startIndex++] = data.ringWidth ?? 0;
    array[startIndex] = nodeIndex;
  }

  setUniforms(params: RenderParams, { gl, uniformLocations }: ProgramInfo) {
    const { u_sizeRatio, u_correctionRatio, u_matrix } = uniformLocations;
    gl.uniform1f(u_correctionRatio ?? null, params.correctionRatio);
    gl.uniform1f(u_sizeRatio ?? null, params.sizeRatio);
    gl.uniformMatrix3fv(u_matrix ?? null, false, params.matrix);
  }
}
