class_name ChancePie
extends RefCounted

## Draws a night's success chance as a pie on the machine's glass: the
## chance as a cyan slice starting at the top and running clockwise, the
## rest in the machine's fault color, a hairline round it, and a pointer at
## the top. Turning the wheel under the pointer is the Spin, at the end of
## the night (see MinigameOverlay). Drawing only: it keeps no state.

const SUCCESS_COLOR := Tokens.SYS_ACCENT
const MISS_COLOR := Color(Tokens.SYS_FAULT, 0.55)
const EDGE_COLOR := Tokens.SYS_LINE
const POINTER_COLOR := Tokens.SYS_TEXT
## Points around a full circle; slices use their share of them.
const POINTS := 64


## Draws the pie on `canvas` with `chance` (0 to 1) as its success slice,
## turned clockwise by `turn` radians, with the pointer above it.
static func draw(canvas: CanvasItem, center: Vector2, radius: float, chance: float, turn := 0.0) -> void:
	var top := -PI / 2 + turn
	var split := top + TAU * clampf(chance, 0.0, 1.0)
	_slice(canvas, center, radius, top, split, SUCCESS_COLOR)
	_slice(canvas, center, radius, split, top + TAU, MISS_COLOR)
	canvas.draw_arc(center, radius, 0, TAU, POINTS, EDGE_COLOR, 1.0)
	# The pointer: a small triangle over the top of the wheel, pointing in.
	var tip := center + Vector2(0, -radius + 2)
	var size := maxf(radius * 0.16, 3.0)
	canvas.draw_colored_polygon(PackedVector2Array([
		tip, tip + Vector2(-size, -size * 1.4), tip + Vector2(size, -size * 1.4)]), POINTER_COLOR)


## How far to turn the wheel so the pointer comes to rest in the slice
## (`land` true) or outside it, somewhere `pick` (0 to 1) along that part,
## after `spins` whole turns. Clear of the slice's edges, so it's never a
## near thing to read.
static func landing_turn(chance: float, land: bool, pick: float, spins := 4) -> float:
	chance = clampf(chance, 0.0, 1.0)
	var start := 0.0 if land else chance
	var span := chance if land else 1.0 - chance
	var margin := minf(0.15, span * 0.25)
	var at := start + span * margin + span * (1.0 - 2.0 * margin) * clampf(pick, 0.0, 1.0)
	# The pointer stays at the top; the wheel turns so that point comes under it.
	return TAU * spins + TAU * (1.0 - at)


static func _slice(canvas: CanvasItem, center: Vector2, radius: float, from: float, to: float, color: Color) -> void:
	if to - from <= 0.001:
		return
	var points := PackedVector2Array([center])
	var steps := maxi(2, ceili(POINTS * (to - from) / TAU))
	for i in steps + 1:
		points.append(center + Vector2.from_angle(lerpf(from, to, float(i) / steps)) * radius)
	canvas.draw_colored_polygon(points, color)
