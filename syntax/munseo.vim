" Marks of objects and cells, headings and bold in documents opened by lua/munseo.lua.
if exists('b:current_syntax')
  finish
endif
syntax match munseoHeading /\v^(⟦\d+:\w+⟧)?#{1,10}( .*)?$/ contains=munseoMark
syntax match munseoBold /\v\\@<!\*\*[^*].{-}\\@<!\*\*/ contains=munseoMark
syntax match munseoMark /⟦[^⟧]*⟧/
highlight default link munseoHeading Title
highlight default munseoBold term=bold cterm=bold gui=bold
highlight default link munseoMark Comment
let b:current_syntax = 'munseo'
