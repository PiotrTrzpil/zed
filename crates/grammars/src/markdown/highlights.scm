[
  (paragraph)
  (indented_code_block)
  (pipe_table)
] @text

; Headings carry their level, so a theme can color them apart; one that only sets
; `title` still colors them all.
(atx_heading
  (atx_h1_marker)) @title.h1.markup

(atx_heading
  (atx_h2_marker)) @title.h2.markup

(atx_heading
  (atx_h3_marker)) @title.h3.markup

(atx_heading
  [
    (atx_h4_marker)
    (atx_h5_marker)
    (atx_h6_marker)
  ]) @title.markup

(setext_heading
  (paragraph) @title.h1.markup
  (setext_h1_underline) @title.h1.markup)

(setext_heading
  (paragraph) @title.h2.markup
  (setext_h2_underline) @title.h2.markup)

(thematic_break) @punctuation.markup

; After `(paragraph) @text`, so quoted text takes this one.
(block_quote
  (paragraph) @quote.markup)

[
  (list_marker_plus)
  (list_marker_minus)
  (list_marker_star)
  (list_marker_dot)
  (list_marker_parenthesis)
] @punctuation.list_marker.markup

[
  (block_quote_marker)
  (block_continuation)
] @punctuation.markup

(pipe_table_header
  "|" @punctuation.markup)

(pipe_table_row
  "|" @punctuation.markup)

(pipe_table_delimiter_row
  "|" @punctuation.markup)

(pipe_table_delimiter_cell
  "-" @punctuation.markup)

[
  (fenced_code_block_delimiter)
  (info_string)
] @punctuation.embedded.markup

(link_reference_definition) @link_text.markup

(link_destination) @link_uri.markup
