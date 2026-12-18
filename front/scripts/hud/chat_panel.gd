extends SystemPanel

## The chat: a log of everything that happens, and a box to type in. The
## game is played around one table, out loud, so for people the log is mostly
## a record (your role, night results, deaths, votes), and the box is how
## terminal bots talk. It is always open; on a tall screen the HUD slides it
## over the town as a sheet, and the player can hide it to see the town.
##
## The chat is the machine's log of the session (docs/LORE.md), so it's on
## its glass, in its mono type, and see-through enough that the town shows
## behind it on a phone. Lines are colored by kind (see Session.log_line):
## what players said in light grey, led by the speaker's SeatBadge; whispers
## in cyan; game news (your role, its results, deaths, votes) in amber; and
## the machine's own lines (the lobby, the connection, errors, help) dim,
## after a `>`.
##
## The box doesn't say which channel plain text goes to (town, jail, mafia,
## dead): someone looking over your shoulder would learn your role from it.
## Typing works like the terminal client: plain text is chat, and commands like `/vote 3` are
## actions; `/help` lists them. Press Enter to start typing and Enter again
## to send; Escape goes back to walking. On a touch screen, tapping the box
## opens the HUD's TextPrompt instead, clear of the keyboard.
##
## Above the log, a row of chips filters it by player: `all`, then each
## player's SeatBadge. Tapping a badge shows only that player's lines (what
## they said and whispered to you), the other badges fade, and tapping it
## again, or `all`, shows everything. `all` stays put at the left, and the
## badges scroll sideways when they don't fit (a swipe that starts on a
## badge scrolls too).

## A line was added to the log.
signal line_added

## Line colors, by kind.
const KIND_COLORS := {
	Session.LINE_CHAT: Tokens.LOG_SAID,
	Session.LINE_WHISPER: Tokens.LOG_WHISPER,
	Session.LINE_GAME: Tokens.LOG_GAME,
	Session.LINE_SYSTEM: Tokens.LOG_MACHINE,
}
## The speaker's badge before a line, in units: about a line's height.
const BADGE_HEIGHT := 7.0
## The send icon, in units.
const SEND_ICON := 11
## The filter chips' badges, in units; a chip is at least TOUCH_MIN tall on
## a touch screen, so a finger can hit one.
const CHIP_BADGE := 8.0
## The `all` chip's text, and the filter's, when off.
const ALL := "all"
const NO_FILTER := -1
## How far a finger moves on the chips before it scrolls them instead of
## tapping one, in pixels (as the wardrobe's rows).
const SCROLL_DEADZONE := 12

## A chat line's "Name (N):" at its start.
static var _SPEAKER_NUMBER := RegEx.create_from_string("^([^\\n]*?) \\(\\d+\\):")

## Set by the style gallery, so the panel shows only the lines it's given
## (show_lines).
var preview := false
## The lot whose lines the log shows, or NO_FILTER for every line.
var filter_lot := NO_FILTER
## Every line the log has been given, each {text, kind, lot}, so a filter
## can show them again.
var _lines: Array[Dictionary] = []
## The row of filter chips above the log: `all`, then the badges' chips (by
## lot) in a sideways scroll.
var filter_row := HBoxContainer.new()
var chip_scroll := ScrollContainer.new()
var _chip_box := HBoxContainer.new()
var _all_chip := Button.new()
var _chips := {}

@onready var log_view: RichTextLabel = %Log
@onready var input: LineEdit = %Input
@onready var send_button: Button = %SendButton

## The HUD's prompt, which the box opens on a touch screen. Set by the HUD.
var prompt: TextPrompt:
	set(value):
		prompt = value
		prompt.attach(input, "Chat", true, {"placeholder": "Type a message"})


func _process(_delta: float) -> void:
	# Enter is how a keyboard starts typing; a phone taps the box.
	var hint := "Tap to chat" if TextPrompt.touch else "Enter to chat"
	if input.placeholder_text != hint:
		input.placeholder_text = hint


func _ready() -> void:
	theme = UiTheme.system()
	super()
	var glass := get_theme_stylebox("panel").duplicate() as StyleBoxFlat
	glass.bg_color.a = Tokens.LOG_GLASS_ALPHA
	add_theme_stylebox_override("panel", glass)
	log_view.add_theme_constant_override("line_separation", Tokens.SPACE_HAIR)
	# Plex Mono runs larger than Atkinson at the same size.
	log_view.add_theme_font_size_override("normal_font_size", Tokens.TYPE_MONO_SMALL)
	log_view.add_theme_font_size_override("bold_font_size", Tokens.TYPE_MONO_SMALL)
	input.add_theme_font_size_override("font_size", Tokens.TYPE_MONO)
	send_button.theme_type_variation = "IconButton"
	send_button.text = ""
	send_button.icon = Icons.get_icon("send")
	send_button.tooltip_text = "Send"
	send_button.add_theme_constant_override("icon_max_width", SEND_ICON)
	send_button.add_theme_color_override("icon_normal_color", Tokens.SYS_DIM)
	for state in ["icon_hover_color", "icon_pressed_color"]:
		send_button.add_theme_color_override(state, Tokens.SYS_ACCENT)
	_add_filter_row()
	if preview:
		return
	show_lines(Session.log_lines)
	Session.log_line.connect(_add_line)
	Session.lobby_changed.connect(_show_lobby_seats)
	_show_lobby_seats()
	# Wired here rather than in hud.tscn: the HUD moves this panel between
	# screen shapes, and a scene connection is lost when its node path changes,
	# which once left Enter, Send and the touch prompt sending nothing.
	input.text_submitted.connect(_on_input_text_submitted)
	send_button.pressed.connect(_on_send_button_pressed)


func _unhandled_key_input(event: InputEvent) -> void:
	var key := event as InputEventKey
	if key == null or not key.pressed or key.echo:
		return
	if (key.keycode == KEY_ENTER or key.keycode == KEY_KP_ENTER) and is_visible_in_tree():
		input.grab_focus()
		get_viewport().set_input_as_handled()


func _input(event: InputEvent) -> void:
	if event.is_action_pressed("ui_cancel") and input.has_focus():
		input.release_focus()
		get_viewport().set_input_as_handled()


## Adds `lines` to the log: Dictionaries of text, kind and lot, as in
## Session.log_lines.
func show_lines(lines: Array) -> void:
	for line: Dictionary in lines:
		_add_line(line["text"], line["kind"], line["lot"])


## Shows only player `lot`'s lines, or every line with NO_FILTER.
func set_filter(lot: int) -> void:
	filter_lot = lot
	_style_chips()
	log_view.clear()
	for line in _lines:
		if _shows(line["lot"]):
			_render(line["text"], line["kind"], line["lot"])


## Puts a chip in the filter row for each seat: Dictionaries of `lot` and
## `alive`, in lot order. The filter is dropped if its player is gone. The
## row hides while there's nobody to filter by.
func show_seats(seats: Array) -> void:
	for chip in _chips.values():
		chip.queue_free()
	_chips.clear()
	for seat: Dictionary in seats:
		var lot: int = seat["lot"]
		var chip := _make_chip(lot, seat.get("alive", true))
		_chip_box.add_child(chip)
		_chips[lot] = chip
	filter_row.visible = not seats.is_empty()
	if filter_lot != NO_FILTER and not _chips.has(filter_lot):
		set_filter(NO_FILTER)
	else:
		_style_chips()


func _show_lobby_seats() -> void:
	var seats := []
	for player in Session.players:
		seats.append({"lot": player.lot, "alive": player.alive})
	show_seats(seats)


func _add_filter_row() -> void:
	filter_row.name = "FilterRow"
	filter_row.add_theme_constant_override("separation", Tokens.SPACE_XS)
	filter_row.visible = false
	$Rows.add_child(filter_row)
	$Rows.move_child(filter_row, 0)
	_all_chip.text = ALL
	_all_chip.theme_type_variation = "QuietButton"
	_all_chip.focus_mode = Control.FOCUS_NONE
	_all_chip.tooltip_text = "Show every line"
	_all_chip.add_theme_font_size_override("font_size", Tokens.TYPE_MONO_SMALL)
	_all_chip.pressed.connect(set_filter.bind(NO_FILTER))
	filter_row.add_child(_all_chip)
	chip_scroll.name = "ChipScroll"
	chip_scroll.size_flags_horizontal = Control.SIZE_EXPAND_FILL
	chip_scroll.vertical_scroll_mode = ScrollContainer.SCROLL_MODE_DISABLED
	chip_scroll.horizontal_scroll_mode = ScrollContainer.SCROLL_MODE_SHOW_NEVER
	chip_scroll.scroll_deadzone = SCROLL_DEADZONE
	_chip_box.add_theme_constant_override("separation", Tokens.SPACE_XS)
	chip_scroll.add_child(_chip_box)
	filter_row.add_child(chip_scroll)


## A chip: player `lot`'s SeatBadge on a quiet button (faded for the dead);
## a tap filters by them, or with them already the filter, shows all again.
func _make_chip(lot: int, alive: bool) -> Button:
	var chip := Button.new()
	chip.theme_type_variation = "QuietButton"
	chip.focus_mode = Control.FOCUS_NONE
	# A button stops touches by default, so a swipe starting on a badge
	# wouldn't scroll the row; the scroll cancels the press once it moves.
	chip.mouse_filter = Control.MOUSE_FILTER_PASS
	chip.tooltip_text = "Show only %d's lines" % (lot + 1)
	var badge := SeatBadge.new()
	badge.number = lot + 1
	badge.faded = not alive
	badge.custom_minimum_size = Vector2(SeatBadge.width_for(lot + 1, CHIP_BADGE), CHIP_BADGE)
	var middle := CenterContainer.new()
	middle.mouse_filter = Control.MOUSE_FILTER_IGNORE
	middle.set_anchors_preset(Control.PRESET_FULL_RECT)
	middle.add_child(badge)
	chip.add_child(middle)
	var tall := float(Tokens.TOUCH_MIN) if TextPrompt.touch else CHIP_BADGE + Tokens.SPACE_XS
	chip.custom_minimum_size = Vector2(badge.custom_minimum_size.x + Tokens.SPACE_XS, tall)
	chip.set_meta("alive", alive)
	chip.pressed.connect(func() -> void:
		set_filter(NO_FILTER if filter_lot == lot else lot))
	return chip


## The chosen chip stays bright and the rest fade; `all` is cyan while it's
## the filter.
func _style_chips() -> void:
	var accent := Tokens.SYS_ACCENT if filter_lot == NO_FILTER else Tokens.SYS_DIM
	_all_chip.add_theme_color_override("font_color", accent)
	for lot: int in _chips:
		var badge: SeatBadge = _chips[lot].get_child(0).get_child(0)
		var chosen := filter_lot == NO_FILTER or filter_lot == lot
		badge.faded = not chosen or not _chips[lot].get_meta("alive")
		badge.modulate.a = 1.0 if chosen else 0.6


## Adds one line to the log, and shows it unless the filter hides it.
func _add_line(text: String, kind: String, lot := -1) -> void:
	_lines.append({"text": text, "kind": kind, "lot": lot})
	if _lines.size() > Session.MAX_LOG_LINES:
		_lines.pop_front()
	if _shows(lot):
		_render(text, kind, lot)
	line_added.emit()


## Whether the filter lets through a line from `lot` (-1 for none).
func _shows(lot: int) -> bool:
	return filter_lot == NO_FILTER or lot == filter_lot


## Writes one line into the log, a player's chat line led by their SeatBadge.
## Lines are added as plain text, never BBCode, because they include what
## other players typed.
func _render(text: String, kind: String, lot: int) -> void:
	if lot >= 0:
		# "Bram (2): hi" reads "Bram: hi" after the badge, which has the 2.
		text = _SPEAKER_NUMBER.sub(text, "$1:", false)
		var badge := SeatBadge.texture(lot + 1, BADGE_HEIGHT)
		log_view.add_image(badge, badge.get_width(), badge.get_height(), Color.WHITE,
				INLINE_ALIGNMENT_CENTER)
		log_view.add_text(" ")
	if kind == Session.LINE_SYSTEM and not text.begins_with("!"):
		text = "> " + text
	log_view.push_color(KIND_COLORS.get(kind, KIND_COLORS[Session.LINE_GAME]))
	log_view.add_text(text)
	log_view.pop()
	log_view.newline()


func _send() -> void:
	var text := input.text.strip_edges()
	if text == "":
		input.release_focus()
		return
	var error := Session.submit(text)
	if error != "":
		Session.add_log_line("! " + error)
		return
	input.clear()


func _on_input_text_submitted(_text: String) -> void:
	_send()
	input.release_focus()


func _on_send_button_pressed() -> void:
	_send()
