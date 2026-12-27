    TYPES:
      BEGIN OF ty_msg,
        number TYPE symsgno,
        text   TYPE string,
      END OF ty_msg,
      ty_msgs TYPE STANDARD TABLE OF ty_msg WITH DEFAULT KEY.

    DATA:
      mt_msgs TYPE ty_msgs,
      mv_lang TYPE string.

    METHODS msag_check
      RETURNING
        VALUE(rv_ok) TYPE abap_bool.

    METHODS msag_write.

    METHODS msag_run.
