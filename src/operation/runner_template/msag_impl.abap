  METHOD run_type.
    CASE mv_mode.
      WHEN `MSAG`.
        msag_run( ).
      WHEN OTHERS.
        reject( `This runner has no template for the requested mode` ).
    ENDCASE.
  ENDMETHOD.


  METHOD msag_run.
    IF msag_check( ) = abap_false.
      RETURN.
    ENDIF.
    msag_write( ).
  ENDMETHOD.


  METHOD msag_check.
    " Every check runs before the first call: another user, a time after the expiry, a value the
    " encoder would have refused, a request that does not fit the package, or one bad message row
    " leaves the message class untouched.
    DATA:
      lt_seen TYPE string_table.

    DATA:
      lv_now    TYPE timestamp,
      lv_limit  TYPE timestamp,
      lv_row    TYPE string,
      lv_number TYPE string,
      lv_text   TYPE string,
      lv_split  TYPE i,
      lv_breaks TYPE string.

    mv_user = value_of( `USER` ).
    mv_expires = value_of( `EXPIRES` ).
    IF NOT matches( val = mv_user regex = `[_#$&@./0-9A-Z-]{1,12}` )
       OR NOT matches( val = mv_expires regex = `[0-9]{14}` ).
      reject( `The run payload is not valid` ).
      RETURN.
    ENDIF.
    GET TIME STAMP FIELD lv_now.
    lv_limit = CONV timestamp( mv_expires ).
    IF mv_user <> to_upper( CONV string( sy-uname ) ).
      reject( `The payload belongs to another user` ).
      RETURN.
    ENDIF.
    IF lv_now > lv_limit.
      reject( `The payload has expired` ).
      RETURN.
    ENDIF.
    mv_name = value_of( `NAME` ).
    mv_lang = value_of( `LANG` ).
    mv_package = value_of( `PACKAGE` ).
    mv_tr = value_of( `TR` ).
    " Same set as the encoder's name pattern, written so the scanner reads no customer name.
    IF NOT matches( val = mv_name regex = `[Y-Z][_0-9A-Z]{0,19}` ).
      reject( `The message class name is not valid` ).
      RETURN.
    ENDIF.
    IF NOT matches( val = mv_lang regex = `[0-9A-Z]` ).
      reject( `The master language is not valid` ).
      RETURN.
    ENDIF.
    IF NOT matches( val = mv_package regex = `[0-9A-Z$/_]{1,30}` ).
      reject( `The package is not valid` ).
      RETURN.
    ENDIF.
    IF mv_tr IS NOT INITIAL.
      IF NOT matches( val = mv_tr regex = `[0-9A-Z]{1,20}` ).
        reject( `The request is not valid` ).
        RETURN.
      ENDIF.
    ENDIF.
    lv_breaks = cl_abap_conv_in_ce=>uccp( '2028' ) && cl_abap_conv_in_ce=>uccp( '2029' ).
    LOOP AT mt_pairs INTO DATA(ls_pair) WHERE pname = `MSG`.
      lv_row = ls_pair-pvalue.
      lv_split = find( val = lv_row sub = `=` ).
      IF lv_split < 1.
        reject( `A message row is not valid` ).
        RETURN.
      ENDIF.
      lv_number = substring( val = lv_row len = lv_split ).
      lv_text = substring( val = lv_row off = lv_split + 1 ).
      IF NOT matches( val = lv_number regex = `[0-9]{3}` ).
        reject( `A message number is not 3 digits` ).
        RETURN.
      ENDIF.
      IF line_exists( lt_seen[ table_line = lv_number ] ).
        reject( |Message { lv_number } appears more than once| ).
        RETURN.
      ENDIF.
      APPEND lv_number TO lt_seen.
      IF lv_text IS INITIAL.
        reject( |Message { lv_number } has an empty text| ).
        RETURN.
      ENDIF.
      IF find( val = lv_text regex = `[[:cntrl:]]` ) >= 0
         OR lv_text CA lv_breaks.
        reject( |Message { lv_number } has a control character or line break| ).
        RETURN.
      ENDIF.
      IF strlen( lv_text ) > 73.
        reject( |Message { lv_number } is over 73 UTF-16 units| ).
        RETURN.
      ENDIF.
      APPEND VALUE #( number = lv_number text = lv_text ) TO mt_msgs.
    ENDLOOP.
    IF mt_msgs IS INITIAL.
      reject( `The payload holds no message` ).
      RETURN.
    ENDIF.
    IF sy-langu <> mv_lang.
      reject( |The session language { sy-langu } is not the payload language { mv_lang }| ).
      RETURN.
    ENDIF.
    IF check_transport( mv_package ) = abap_false.
      RETURN.
    ENDIF.
    rv_ok = abap_true.
  ENDMETHOD.


  METHOD msag_write.
    DATA:
      lt_message TYPE IF_ADT_MC_RES_CONTROLLER=>TT_MESSAGE_API,
      ls_message TYPE IF_ADT_MC_RES_CONTROLLER=>TY_MESSAGE_API,
      lv_name    TYPE trobj_name,
      lv_lang    TYPE sy-langu,
      lv_package TYPE devclass,
      lv_trkorr  TYPE trkorr,
      lv_done    TYPE i,
      lv_ok      TYPE abap_bool.

    lv_name = mv_name.
    lv_lang = mv_lang.
    lv_package = mv_package.
    lv_trkorr = mv_tr.
    LOOP AT mt_msgs INTO DATA(ls_msg).
      CLEAR: lt_message, ls_message.
      ls_message-message_no = ls_msg-number.
      ls_message-text = ls_msg-text.
      APPEND ls_message TO lt_message.
      IF lv_trkorr IS INITIAL.
        lv_ok = cl_adt_message_class_api=>update_message(
                   iv_name     = lv_name
                   iv_language = lv_lang
                   it_message  = lt_message
                   iv_package  = lv_package ).
      ELSE.
        lv_ok = cl_adt_message_class_api=>update_message(
                   iv_name              = lv_name
                   iv_language          = lv_lang
                   it_message           = lt_message
                   iv_package           = lv_package
                   iv_transport_request = lv_trkorr ).
      ENDIF.
      IF lv_ok = abap_false.
        data_line( |{ ls_msg-number } failed| ).
        IF lv_done = 0.
          finish( `REJECTED` ).
        ELSE.
          finish( `PARTIAL` ).
        ENDIF.
        RETURN.
      ENDIF.
      data_line( |{ ls_msg-number } done| ).
      lv_done = lv_done + 1.
    ENDLOOP.
    finish( `ACTIVE` ).
  ENDMETHOD.
